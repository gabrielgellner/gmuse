//! **The recorder: the program bus to a file** — #412, `docs/design/decks.md` §2.
//!
//! **It taps the program bus and nothing else**, after every channel's fader, so a channel
//! with its fader down is never in a recording and the cue never is, in any routing. That
//! is the rule that lets a laptop with one stereo out cue over its speakers and still record
//! a clean mix.
//!
//! Three pieces, split by what each may do:
//!
//! - **The tap**, in the render step: copies the program bus into a ring while recording is
//!   on. No allocation, no lock, no syscall; a full ring drops frames and counts them.
//! - **The writer**, a thread of its own: drains the ring into the file. Everything that
//!   touches a file is here.
//! - **The file**, 32-bit float WAV at the device's rate and the bus's two channels, so what
//!   is recorded is exactly what the program bus held, unconverted. It becomes RF64 when it
//!   passes 4 GB, about three hours: a long set is the case this exists for.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use super::{BUS_CHANNELS as BUS, PlayerEvent, Shared};

/// **How much the ring holds**, in seconds: the writer drains it every 50 ms, so two seconds
/// is forty missed wake-ups before a frame is lost.
const RING_SECONDS: usize = 2;

/// How often the writer drains the ring.
const DRAIN_EVERY: Duration = Duration::from_millis(50);

/// The longest the writer waits, after turning recording off, for the render step to say
/// it has seen that. A stream that has stopped calling back never will.
const HEARD_WITHIN: Duration = Duration::from_millis(500);

/// The ring between the tap and the writer, sized for the device's rate.
pub(super) fn ring(rate: u32) -> (rtrb::Producer<f32>, rtrb::Consumer<f32>) {
    rtrb::RingBuffer::new(rate as usize * RING_SECONDS * BUS)
}

/// **The render step's end of the recorder.**
pub(super) struct Tap {
    producer: rtrb::Producer<f32>,
}

impl Tap {
    pub(super) fn new(producer: rtrb::Producer<f32>) -> Self {
        Tap { producer }
    }

    /// **One stretch of the program bus into the ring**, as much of it as fits; what does not
    /// is counted in `Shared::record_dropped`, in frames. Real-time safe: two slice copies.
    pub(super) fn take(&mut self, program: &[f32], shared: &Shared) {
        let fits = self.producer.slots().min(program.len()) / BUS * BUS;
        if let Ok(mut chunk) = self.producer.write_chunk(fits) {
            let (a, b) = chunk.as_mut_slices();
            a.copy_from_slice(&program[..a.len()]);
            b.copy_from_slice(&program[a.len()..a.len() + b.len()]);
            chunk.commit_all();
        }
        if fits < program.len() {
            shared
                .record_dropped
                .fetch_add(((program.len() - fits) / BUS) as u64, Ordering::Relaxed);
        }
    }
}

/// What the writer is told.
#[derive(Debug)]
pub(super) enum RecordCmd {
    /// Start a recording in this directory, or say there is nowhere to put one.
    Start(Option<PathBuf>),
    Stop,
}

/// **What the recorder did**, for a view to say.
#[derive(Debug, Clone, PartialEq)]
pub enum Recorder {
    Started {
        path: PathBuf,
    },
    Stopped {
        path: PathBuf,
        /// How long the file is, in frames at the device's rate.
        frames: u64,
        rate: u32,
        /// Frames the writer fell too far behind to keep. Zero, or the recording has holes.
        dropped: u64,
    },
    Failed(String),
}

impl Recorder {
    /// One line a person reads.
    pub fn said(&self) -> String {
        match self {
            Recorder::Started { path } => format!("recording to {}", path.display()),
            Recorder::Stopped {
                path,
                frames,
                rate,
                dropped,
            } => {
                let secs = *frames as f64 / f64::from((*rate).max(1));
                let mut line = format!(
                    "recorded {}:{:04.1} to {}",
                    (secs / 60.0) as u64,
                    secs % 60.0,
                    path.display()
                );
                if *dropped > 0 {
                    line.push_str(&format!(" — {dropped} frames dropped, it has gaps"));
                }
                line
            }
            Recorder::Failed(why) => format!("recording failed: {why}"),
        }
    }
}

/// **The writer thread.** Runs until `cmds` disconnects, which is the handle being dropped;
/// a recording still going then is finished, so quitting does not lose it.
pub(super) fn run(
    cmds: Receiver<RecordCmd>,
    mut ring: rtrb::Consumer<f32>,
    shared: Arc<Shared>,
    rate: u32,
    events: Sender<PlayerEvent>,
) {
    let say = |news: Recorder| {
        let _ = events.try_send(PlayerEvent::Recorder(news));
    };
    let mut writing: Option<Wav> = None;
    let mut scratch: Vec<u8> = Vec::new();
    loop {
        let cmd = cmds.recv_timeout(DRAIN_EVERY);
        match cmd {
            Ok(RecordCmd::Start(_)) if writing.is_some() => {}
            Ok(RecordCmd::Start(None)) => {
                say(Recorder::Failed("no recordings directory is set".into()));
            }
            Ok(RecordCmd::Start(Some(dir))) => {
                let path = dir.join(file_name(std::time::SystemTime::now()));
                let made = std::fs::create_dir_all(&dir).and_then(|()| Wav::create(&path, rate));
                match made {
                    Ok(wav) => {
                        // Anything left from a recording that ended mid-buffer is not this one's.
                        let stale = ring.slots();
                        if let Ok(chunk) = ring.read_chunk(stale) {
                            chunk.commit_all();
                        }
                        shared.record_dropped.store(0, Ordering::Relaxed);
                        // The file exists before the tap opens, so nothing is taken for nowhere.
                        shared.recording.store(true, Ordering::Release);
                        say(Recorder::Started { path });
                        writing = Some(wav);
                    }
                    Err(e) => say(Recorder::Failed(format!("{}: {e}", path.display()))),
                }
            }
            Ok(RecordCmd::Stop) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(wav) = writing.take() {
                    say(finish(wav, &mut ring, &shared, &mut scratch));
                }
                if cmd.is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(wav) = writing.as_mut()
            && let Err(e) = drain(&mut ring, wav, &mut scratch)
        {
            // A disk that filled: stop taking, keep what was written, and say so.
            shared.recording.store(false, Ordering::Release);
            let path = wav.path.clone();
            if let Some(wav) = writing.take() {
                let _ = wav.finish(u32::MAX as u64);
            }
            say(Recorder::Failed(format!("{}: {e}", path.display())));
        }
    }
}

/// **Stop taking, then keep everything that was taken.** The tap may be partway through a
/// buffer when the flag goes down, so the writer waits for the render step to say it has
/// seen it before the last drain; after that nothing more can arrive.
fn finish(
    mut wav: Wav,
    ring: &mut rtrb::Consumer<f32>,
    shared: &Shared,
    scratch: &mut Vec<u8>,
) -> Recorder {
    shared.recording.store(false, Ordering::Release);
    let deadline = Instant::now() + HEARD_WITHIN;
    while shared.record_heard.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let path = wav.path.clone();
    let drained = drain(ring, &mut wav, scratch);
    let rate = wav.rate;
    let dropped = shared.record_dropped.load(Ordering::Relaxed);
    match drained.and_then(|()| wav.finish(u32::MAX as u64)) {
        Ok(frames) => Recorder::Stopped {
            path,
            frames,
            rate,
            dropped,
        },
        Err(e) => Recorder::Failed(format!("{}: {e}", path.display())),
    }
}

/// Everything in the ring into the file.
fn drain(
    ring: &mut rtrb::Consumer<f32>,
    wav: &mut Wav,
    scratch: &mut Vec<u8>,
) -> std::io::Result<()> {
    let n = ring.slots() / BUS * BUS;
    if n == 0 {
        return Ok(());
    }
    let Ok(chunk) = ring.read_chunk(n) else {
        return Ok(());
    };
    let (a, b) = chunk.as_slices();
    scratch.clear();
    scratch.extend(a.iter().chain(b).flat_map(|s| s.to_le_bytes()));
    chunk.commit_all();
    wav.write(scratch, (n / BUS) as u64)
}

/// **A recording's name: when it started, in UTC.** `2026-12-01 03.26.14Z.wav` — sortable,
/// legal on every filesystem the library is (no colons), and never the same twice in a
/// session. UTC because a local time needs a time-zone database, and the `Z` says so.
fn file_name(at: std::time::SystemTime) -> String {
    let secs = at
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d) = civil(secs / 86_400);
    let s = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02} {:02}.{:02}.{:02}Z.wav",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date — Howard Hinnant's `civil_from_days`.
fn civil(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// **A float WAV being written**, with room left at its head to become RF64.
///
/// Laid out so every size is at a fixed offset: `RIFF` · `JUNK` (28 bytes, which RF64's
/// `ds64` takes over) · `fmt ` (IEEE float, 18 bytes) · `fact` · `data`. The sizes are written
/// at the end, when they are known.
struct Wav {
    file: BufWriter<File>,
    path: PathBuf,
    rate: u32,
    frames: u64,
}

const RIFF_SIZE_AT: u64 = 4;
const JUNK_AT: u64 = 12;
const FACT_FRAMES_AT: u64 = 82;
const DATA_SIZE_AT: u64 = 90;
const HEADER: u64 = 94;
const FRAME_BYTES: u64 = (BUS * 4) as u64;

impl Wav {
    fn create(path: &Path, rate: u32) -> std::io::Result<Wav> {
        let mut file = BufWriter::new(File::create_new(path)?);
        let mut h = Vec::with_capacity(HEADER as usize);
        h.extend(b"RIFF");
        h.extend(0u32.to_le_bytes());
        h.extend(b"WAVE");
        h.extend(b"JUNK");
        h.extend(28u32.to_le_bytes());
        h.extend([0u8; 28]);
        h.extend(b"fmt ");
        h.extend(18u32.to_le_bytes());
        h.extend(3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
        h.extend((BUS as u16).to_le_bytes());
        h.extend(rate.to_le_bytes());
        h.extend((rate * FRAME_BYTES as u32).to_le_bytes());
        h.extend((FRAME_BYTES as u16).to_le_bytes());
        h.extend(32u16.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(b"fact");
        h.extend(4u32.to_le_bytes());
        h.extend(0u32.to_le_bytes());
        h.extend(b"data");
        h.extend(0u32.to_le_bytes());
        debug_assert_eq!(h.len() as u64, HEADER);
        file.write_all(&h)?;
        Ok(Wav {
            file,
            path: path.to_path_buf(),
            rate,
            frames: 0,
        })
    }

    fn write(&mut self, bytes: &[u8], frames: u64) -> std::io::Result<()> {
        self.file.write_all(bytes)?;
        self.frames += frames;
        Ok(())
    }

    /// **The sizes, now they are known.** `limit` is the most a RIFF size field can hold;
    /// past it the file becomes RF64 (EBU Tech 3306), its sizes in `ds64` and the 32-bit
    /// fields set to all ones. A parameter so a test can cross it without writing 4 GB.
    fn finish(self, limit: u64) -> std::io::Result<u64> {
        let data = self.frames * FRAME_BYTES;
        let riff = HEADER - 8 + data;
        let mut file = self.file.into_inner().map_err(|e| e.into_error())?;
        let mut at = |offset: u64, bytes: &[u8]| -> std::io::Result<()> {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(bytes)
        };
        if riff <= limit {
            at(RIFF_SIZE_AT, &(riff as u32).to_le_bytes())?;
            at(FACT_FRAMES_AT, &(self.frames as u32).to_le_bytes())?;
            at(DATA_SIZE_AT, &(data as u32).to_le_bytes())?;
        } else {
            at(0, b"RF64")?;
            at(RIFF_SIZE_AT, &u32::MAX.to_le_bytes())?;
            let mut ds64 = Vec::with_capacity(36);
            ds64.extend(b"ds64");
            ds64.extend(28u32.to_le_bytes());
            ds64.extend(riff.to_le_bytes());
            ds64.extend(data.to_le_bytes());
            ds64.extend(self.frames.to_le_bytes());
            ds64.extend(0u32.to_le_bytes());
            at(JUNK_AT, &ds64)?;
            at(FACT_FRAMES_AT, &u32::MAX.to_le_bytes())?;
            at(DATA_SIZE_AT, &u32::MAX.to_le_bytes())?;
        }
        file.sync_all()?;
        Ok(self.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmuse-record-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn u64_at(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
    }

    /// Frames as the tap would hand them over, as bytes.
    fn frames(n: usize) -> Vec<u8> {
        (0..n)
            .flat_map(|i| [i as f32 / 1000.0, -(i as f32) / 1000.0])
            .flat_map(f32::to_le_bytes)
            .collect()
    }

    /// **The file reads back as what was written**, through symphonia rather than this
    /// module's own idea of the layout — so a header this writer and its test agree on but
    /// nothing else reads would fail here.
    #[test]
    fn a_recording_reads_back_as_float_stereo() {
        use symphonia::core::formats::probe::Hint;
        use symphonia::core::io::MediaSourceStream;

        let path = temp("read").join("r.wav");
        let mut wav = Wav::create(&path, 48_000).unwrap();
        wav.write(&frames(3000), 3000).unwrap();
        assert_eq!(wav.finish(u32::MAX as u64).unwrap(), 3000);

        let mss = MediaSourceStream::new(Box::new(File::open(&path).unwrap()), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("wav");
        let mut format = symphonia::default::get_probe()
            .probe(&hint, mss, Default::default(), Default::default())
            .expect("symphonia reads the recording");
        let track = format
            .default_track(symphonia::core::formats::TrackType::Audio)
            .unwrap();
        let params = track
            .codec_params
            .as_ref()
            .unwrap()
            .audio()
            .unwrap()
            .clone();
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &Default::default())
            .unwrap();
        let mut got: Vec<f32> = Vec::new();
        while let Ok(Some(packet)) = format.next_packet() {
            let buf = decoder.decode(&packet).unwrap();
            let mut raw = vec![0.0f32; buf.samples_interleaved()];
            buf.copy_to_slice_interleaved(&mut raw[..]);
            got.extend(raw);
        }
        let want: Vec<f32> = (0..3000)
            .flat_map(|i| [i as f32 / 1000.0, -(i as f32) / 1000.0])
            .collect();
        assert_eq!(got.len(), want.len(), "the recording is the wrong length");
        assert_eq!(got, want, "the recording is not what was written");
    }

    /// **Past the RIFF limit the file becomes RF64**, its sizes in `ds64` — EBU Tech 3306.
    /// The limit is lowered so the test crosses it; the instrument is the same file under the
    /// real limit staying RIFF with its sizes in place.
    #[test]
    fn past_four_gigabytes_a_recording_becomes_rf64() {
        let dir = temp("rf64");
        let write = |name: &str, limit: u64| -> Vec<u8> {
            let path = dir.join(name);
            let mut wav = Wav::create(&path, 44_100).unwrap();
            wav.write(&frames(100), 100).unwrap();
            wav.finish(limit).unwrap();
            std::fs::read(path).unwrap()
        };
        let riff = write("riff.wav", u32::MAX as u64);
        assert_eq!(&riff[..4], b"RIFF", "the instrument");
        assert_eq!(u32_at(&riff, 4) as usize, riff.len() - 8);
        assert_eq!(u32_at(&riff, DATA_SIZE_AT as usize), 800);

        let rf64 = write("rf64.wav", 100);
        assert_eq!(&rf64[..4], b"RF64");
        assert_eq!(u32_at(&rf64, 4), u32::MAX);
        assert_eq!(&rf64[12..16], b"ds64");
        assert_eq!(
            u64_at(&rf64, 20) as usize,
            rf64.len() - 8,
            "ds64's RIFF size"
        );
        assert_eq!(u64_at(&rf64, 28), 800, "ds64's data size");
        assert_eq!(u64_at(&rf64, 36), 100, "ds64's sample count");
        assert_eq!(u32_at(&rf64, DATA_SIZE_AT as usize), u32::MAX);
    }

    /// **A full ring drops and counts, and never blocks** — the tap's one promise to the render
    /// step. The instrument is the count of frames that did fit, read from the ring.
    #[test]
    fn a_full_ring_drops_frames_and_counts_them() {
        let shared = Shared::new();
        let (producer, consumer) = rtrb::RingBuffer::new(100 * BUS);
        let mut tap = Tap::new(producer);
        tap.take(&vec![0.5; 160 * BUS], &shared);
        assert_eq!(
            consumer.slots(),
            100 * BUS,
            "the instrument: the ring filled"
        );
        assert_eq!(shared.record_dropped.load(Ordering::Relaxed), 60);
    }

    #[test]
    fn a_recording_is_named_for_when_it_started() {
        // 2026-12-01 03:26:14 UTC.
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_796_095_574);
        assert_eq!(file_name(at), "2026-12-01 03.26.14Z.wav");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
    }
}
