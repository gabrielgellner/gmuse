//! **The librarian thread.** It owns the log and the projection; everything
//! else holds a pointer to the last thing it published.
//!
//! `gmuse-engine-architecture.md` §8.5 is the design.
//!
//! ## The control thread never folds
//!
//! A full fold is hundreds of milliseconds on this library — the log parse
//! alone is 314ms — which I6 does not permit on a thread with a deadline.
//!
//! Nothing enforces that by construction: a fold is an ordinary function call
//! and any thread can make one. What keeps it true is that [`Desk`] hands out
//! `Arc<Answer>` and no `&mut` to anything foldable, so the only code that *can*
//! fold is on the far side of the channel.
//!
//! ## Writes are sent, not taken
//!
//! A `Mutex<Instance>` would be smaller, and would put every writer back on
//! the caller's thread. A rating taken while a scan held the lock would block
//! the render, which is I6's head-of-line blocking wearing a different hat.
//!
//! So a write goes on a queue and the caller carries on; the next publication
//! is how it finds out. [`Desk::settled`] is for the two places that must
//! wait — a test, and quitting.

pub mod programme;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use arc_swap::ArcSwap;
use crossbeam_channel::{Sender, unbounded};

use crate::facts::{Blast, Record, Touched};
use crate::model::durable::LogError;
use crate::model::entity::Device;
use crate::model::id::Id;
use crate::model::instance::Instance;
use crate::model::seam::Librarian;
use crate::operations::scan::Holdings;
use crate::projection::Projected;
use crate::projection::catalogue::Catalogue;

/// What the desk hands back when you ask: everything derived from the log,
/// folded together.
///
/// The two travel as a pair because they are one fold. Refreshing them at
/// separate moments would let them disagree about what the log says.
#[derive(Default)]
pub struct Answer {
    /// What the player is allowed to ask (#77's seam).
    pub library: Librarian,
    /// Plays, ratings and views.
    ///
    /// Its own `Arc` inside the published one, so a holder that only wants
    /// this — the UI's rating and play lookups — can keep it without pinning
    /// the whole fold.
    pub listened: Arc<crate::projection::heard::Heard>,
    /// **Which devices have said what they hold** — one bit per device, from the fold.
    ///
    /// Small and load-bearing: `bridge::librarian_from` keys its scan bootstrap on exactly this
    /// question, and it is the one thing a reader wanted from `Catalogue::holdings` that is not
    /// about listening — so it comes out here rather than riding along in `listened` (#261).
    pub asserted: std::collections::BTreeSet<Id<Device>>,
    /// What moved to produce this answer, relative to the one before it.
    ///
    /// A reader that keeps its own derived state — a rendered list, a filtered
    /// selection — reads this to find out how much of it to throw away.
    pub changed: Changed,
    /// What this device holds, as the last scan left it.
    ///
    /// Published rather than kept privately because the caller persists it:
    /// the scan runs here, so this is the only place its result exists.
    pub holdings: Arc<Holdings>,
    /// A scan is running. Display only — nothing waits on it.
    pub scanning: bool,
}

/// **What a walk found, on its way back to the thread that owns the log** — #260.
///
/// Boxed in [`Job::Walked`] because the holdings of a real library are large and every other
/// variant would grow to match.
struct Walked {
    fresh: crate::operations::scan::Holdings,
    report: crate::operations::scan::ScanReport,
    roots: Vec<PathBuf>,
    cache: Option<PathBuf>,
}

/// A change to the log, or a reason to publish again.
enum Job {
    /// Apply this to the log, flush it, and publish. Boxed because it
    /// crosses a thread.
    Say(Box<dyn FnOnce(&mut Instance) + Send>),
    /// A scan reconciled the disk; these are the holdings now.
    Holdings(Holdings),
    /// **Every record, for a caller that asked** — #256.
    ///
    /// Replaces `Librarian.records`, which was a clone of the whole log carried by
    /// every fold: 75.5 MB of the 102 MB a fold of the real library kept, for a field
    /// whose only production reader took its `len()`.
    ///
    /// On demand and over a channel, because the librarian thread owns the `Instance`
    /// and is the only thing that can answer. A caller that wants the log pays for it
    /// when it asks; a caller that wants a row pays nothing.
    Records(Sender<std::collections::BTreeSet<crate::facts::Record>>),
    /// **Who said what about one thing** — #256, the info panel's history.
    ///
    /// Answered here because this thread owns both halves: the log to scan, and the
    /// published fold to resolve an id in a fact into a name a person reads. The answer
    /// is a handful of rows about one focus, where the input is 280,000 records — which
    /// is the whole argument for asking rather than holding a copy.
    History {
        focus: crate::model::focus::Focus,
        reply: Sender<Vec<crate::model::seam::Happened>>,
    },
    /// **The programme: what plays next, and in what order** — #257.
    ///
    /// Here because this thread is the only one holding both halves the answer needs —
    /// the programme itself, and the published fold that turns a row into a path. A
    /// caller that resolved its own would be a second thing deciding what plays.
    ///
    /// **Not a log change.** The programme is playback state, not a fact; it publishes
    /// nothing and appends nothing, so a `Look` costs the same as a `Records` and a
    /// `Reorder` costs a permutation check.
    Programme {
        ask: programme::Ask,
        reply: Sender<programme::Reply>,
    },
    /// **Read the log again, because somebody else appended to it** — #236.
    ///
    /// For a reading desk following an engine (#219): the engine is the appender
    /// and this view learns from the `library` topic that there is more to read.
    /// Merged rather than replaced, so the change it publishes is the difference
    /// and not a rebuild — a rating from another client stays one `Touched`.
    Reread,
    /// Reconcile the disk under these roots, here rather than on the caller's
    /// thread.
    ///
    /// **The walk itself is not done here** — #260. It reads 7,267 files on the real
    /// library and this thread serves every read, so a `Look` queued behind it waited
    /// **9.26s** while a play gesture went unanswered. The walk goes to a thread of its own
    /// and comes back as [`Job::Walked`].
    Scan {
        roots: Vec<PathBuf>,
        /// Where to persist what it found, so the next launch starts warm.
        /// `None` writes nothing, which is what a test wants.
        cache: Option<PathBuf>,
    },
    /// **A walk finished; here is what it found** — #260.
    ///
    /// Everything after the walk stays on this thread, because all of it needs the log: the
    /// catalogue fold, `worth_asserting`, and the append. Only the disk left.
    ///
    /// Not constructible from outside — `Job` is private, and the only sender is the walker
    /// this thread spawned.
    Walked(Box<Walked>),
    /// **Rewrite the log without its superseded records** — #218, #201.
    ///
    /// The one job that removes rather than adds, which is why it is behind
    /// [`Appender`]: a process that may not append certainly may not rewrite.
    Compact,
    /// Nothing changed here — fold and publish anyway.
    Advance,
    /// Reply when everything queued before this has been published.
    Settled(Sender<()>),
}

/// Where the rest of the program asks.
///
/// The metaphor is the literal one: you ask at the desk rather than walking
/// into the stacks yourself. Nothing here hands out the log — you send a
/// request and read what was published — which is the shape I15 and I16
/// describe. (`Librarian` was already the read surface in `model::seam`, so
/// the thing holding the thread needed its own word.)
///
/// Cheap to clone: the current answer costs one atomic load and an `Arc`
/// bump, so a draw loop can take a fresh one every frame.
pub struct Desk {
    device: Id<Device>,
    current: Arc<ArcSwap<Answer>>,
    /// What finished scans had to say. Drained when the caller feels like it;
    /// nothing here waits on a reader.
    pub scans: crossbeam_channel::Receiver<crate::operations::scan::ScanReport>,
    jobs: Sender<Job>,
    /// **Whether this desk may add to the log** — the one bool, turned into a
    /// type by [`Desk::appender`] and never read anywhere else.
    ///
    /// §4.4 makes the librarian *the process's single appender*, and
    /// `durable::log_path` is one file per **device** — which comes from
    /// `machine_id`, so two processes on one machine mean the same file. That is
    /// not merely a race: `Stamp.device` is documented as "the final tiebreak,
    /// so two devices cannot produce an equal stamp", and two appenders sharing
    /// one device id break the thing the field exists to guarantee.
    ///
    /// A view that only reads is entitled to fold the log (I15) and is not
    /// entitled to add to it. Before this, the only door was `say` and the guard
    /// was a bool at the one call site that remembered to check.
    appends: bool,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// **The half of a desk that adds to the log.**
///
/// Reached only through [`Desk::appender`], which answers `None` on a reading
/// desk. A borrow rather than a clone so it cannot be stored somewhere the
/// desk's lifetime does not cover — the point is that obtaining one is the
/// moment the question gets asked.
pub struct Appender<'a> {
    jobs: &'a Sender<Job>,
}

impl Appender<'_> {
    /// Append to the log, off this thread.
    ///
    /// Returns immediately. The caller learns the result through the next
    /// [`Desk::current`], like every other reader: a writer is not privileged
    /// just because it was the one who wrote.
    pub fn say(&self, say: impl FnOnce(&mut Instance) + Send + 'static) {
        let _ = self.jobs.send(Job::Say(Box::new(say)));
    }

    /// A scan happened elsewhere. These are the holdings now.
    pub fn holdings(&self, held: Holdings) {
        let _ = self.jobs.send(Job::Holdings(held));
    }

    /// Reconcile the disk, off this thread.
    ///
    /// Returns immediately, which is the point: a cold pass re-reads every
    /// file. The caller learns it started from [`Answer::scanning`] and learns
    /// what it found from [`Desk::scans`].
    ///
    /// **Here rather than on `Desk` because a scan appends.** It is also a
    /// discovery rather than a derivation, which `access-layers.md` §3a puts out
    /// of a read's reach for a second, independent reason.
    pub fn scan(&self, roots: Vec<PathBuf>, cache: Option<PathBuf>) {
        let _ = self.jobs.send(Job::Scan { roots, cache });
    }

    /// **Rewrite the log with the dead weight dropped.**
    ///
    /// Here because it rewrites the log, which is strictly more than appending to it:
    /// only the process holding the append lock may, and a `shelf compact` beside a
    /// running engine has to ask rather than do.
    ///
    /// **It said this before it was true** — #261. The doc has always named `Appender`
    /// as the gate while the method sat on `Desk`, where what actually stopped a
    /// reading desk was that it has no file to rewrite: `writing: None`, so it
    /// compacted its in-memory log and quietly did nothing. That is §4.2's shape, a
    /// gate naming a thing that exists rather than a capability that does not, and the
    /// fix is to put the method where the sentence says it is.
    ///
    /// Returns immediately. What it dropped shows up as the next published fold having
    /// fewer records, and the librarian thread commits the result.
    pub fn compact(&self) {
        let _ = self.jobs.send(Job::Compact);
    }
}

impl Desk {
    /// **Every record the log holds** — #256.
    ///
    /// A clone, and the cost is the point: the log of a real library is 83.5 MB, and
    /// `Librarian.records` used to hand every fold a copy of it so that callers would
    /// not have to ask. The only production reader took its `len()`.
    ///
    /// So this is the door for the callers that genuinely want the log — a test
    /// simulating a relaunch, and eventually the info panel, which `info-panel.md`
    /// still marks *proposal, not built*. They pay when they ask.
    ///
    /// `None` if the librarian thread has gone, which for a live desk it has not.
    pub fn records(&self) -> Option<std::collections::BTreeSet<crate::facts::Record>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.jobs.send(Job::Records(tx)).ok()?;
        rx.recv().ok()
    }

    /// **What the log says about one thing, newest first** — #256.
    ///
    /// The info panel's history. Asked rather than held: it used to read a clone of the
    /// whole log that every fold carried, and it is opened deliberately and cached per
    /// focus, so a question on focus change is the right shape for it.
    ///
    /// Empty if the librarian thread has gone — which for a live desk it has not, and an
    /// empty history is the honest answer for a surface that cannot be told anything.
    pub fn history(&self, focus: crate::model::focus::Focus) -> Vec<crate::model::seam::Happened> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        if self.jobs.send(Job::History { focus, reply: tx }).is_err() {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    /// **Ask the programme what plays next, or change it** — #257.
    ///
    /// One round trip to the librarian thread. Off the decoder's deadline by design: the
    /// engine holds a window of two or three cues and answers `NeedNext` locally, then
    /// refills through here.
    ///
    /// `None` if the librarian thread has gone, which for a live desk it has not. A
    /// caller that gets one has no programme to play and should stop rather than guess.
    pub fn programme(&self, ask: programme::Ask) -> Option<programme::Reply> {
        self.programme_later(ask)?.recv().ok()
    }

    /// **The same ask, without waiting for the answer** — #257.
    ///
    /// For the engine's control thread, which must not block on this one. Jobs are FIFO,
    /// so a refill queued behind a scan of 7,267 files would wait seconds — and I16 keeps
    /// the librarian off the control thread precisely so a long job cannot stall
    /// transport.
    ///
    /// **The window is what makes that safe.** The engine holds two or three cues, so it
    /// is not waiting on this answer to play anything; it polls the receiver on a later
    /// tick and absorbs the reply whenever it arrives. Two cues of four-minute tracks is
    /// eight minutes of slack against a librarian that is busy.
    pub fn programme_later(
        &self,
        ask: programme::Ask,
    ) -> Option<crossbeam_channel::Receiver<programme::Reply>> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.jobs.send(Job::Programme { ask, reply: tx }).ok()?;
        Some(rx)
    }

    /// Start the thread and publish the first fold.
    ///
    /// **`log` must be the one parsed from `data_dir`**, and that is a contract rather than a
    /// convention since #258. A reread reads only what was *appended*, addressed from a byte
    /// offset per file — and those offsets are taken from the files that exist when this is
    /// called, on the reasoning that `log` was just parsed from them. Hand it a log from
    /// somewhere else and the first reread finds nothing new, for ever.
    ///
    /// A log that is *empty* and a directory that is empty agree, which is the ordinary test
    /// case; a file appearing afterwards has no offset and is read whole. The trap is only a
    /// non-empty directory paired with a log that does not match it.
    ///
    /// The first fold happens here, synchronously, so a caller never sees an
    /// empty library. Every fold after it is on the thread.
    pub fn open(
        log: Instance,
        held: Holdings,
        device: Id<Device>,
        now: i64,
        data_dir: Option<PathBuf>,
    ) -> Desk {
        let projected = Projected::rebuild(log.records());
        Desk::spawn(log, projected, held, device, now, data_dir, true, true)
    }

    /// **Open the library without parsing its log** — #269.
    ///
    /// What the engine opens. The projection comes from the snapshot the last
    /// engine left (`reading`: 6.9 MB of postcard, or a fold from the log if
    /// the snapshot is absent or behind), and the log is resumed from that
    /// projection's position — the clock seeded, the flush mark set, and
    /// **no records held**. They stay on disk: `records`, `history` and
    /// `compact` read them back when asked, every commit sheds what it wrote,
    /// and a fact that cannot be applied in place refolds from the file.
    ///
    /// The same shape as [`Desk::read_only`] with one difference — this one
    /// claims the append. A follower and an engine differ in who won the
    /// lock, not in what they hold.
    pub fn resume(held: Holdings, device: Id<Device>, now: i64, data_dir: PathBuf) -> Desk {
        let projected = reading(&data_dir, device, now);
        let log = Instance::resume(device, projected.position(), now);
        Desk::spawn(
            log,
            projected,
            held,
            device,
            now,
            Some(data_dir),
            false,
            true,
        )
    }

    /// Start the thread. **`holds_records` is whether `log` is the whole log** — the
    /// difference between a desk opened over a parsed log (`open`, and every test) and one
    /// that resumed from a projection (`resume`, `read_only`) and reads the files for
    /// anything the projection does not hold (#269).
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        log: Instance,
        projected: Projected,
        held: Holdings,
        device: Id<Device>,
        now: i64,
        data_dir: Option<PathBuf>,
        holds_records: bool,
        // **Whether anything reads `Answer::library`** — see `fold`. A view whose rows come
        // over a socket reads none of it and should not pay 26.5 MB to derive it.
        derives: bool,
    ) -> Desk {
        // The first answer is everything arriving at once, which is a rebuild
        // from the point of view of anyone holding derived state.
        let held = Arc::new(held);
        // **Taken here, not on the thread** — #261. These say how far each log file has been
        // read, and the answer is "as far as `log` goes". Taking them on the librarian thread
        // took them at an unspecified moment *after* the caller had the desk — so an append
        // that landed in between was counted as already-read and never seen again.
        //
        // Found by a test that wrote the log right after `Desk::open` and passed alone while
        // failing beside anything else, which is what a race looks like from outside.
        let ends: crate::model::durable::Ends = data_dir
            .as_deref()
            .map(crate::model::durable::ends_in)
            .unwrap_or_default();
        let current = Arc::new(ArcSwap::from_pointee(fold(
            projected.catalogue(),
            log.records(),
            &held,
            device,
            now,
            Changed::Rebuild,
            false,
            derives,
        )));
        let (tx, rx) = unbounded::<Job>();
        let (reports, scans) = unbounded();
        let published = Arc::clone(&current);

        // **The right to append, claimed here and held for this desk's life** —
        // #218. One process per log, enforced by the kernel rather than by §4.4
        // being read.
        //
        // Failing to get it is not fatal and not silent: what comes back is a
        // *reading* desk, which is the same shape `Desk::read_only` produces and
        // which every `appender()` call site already handles. A caller that must
        // append — the engine — checks and says so.
        let writing = match &data_dir {
            Some(dir) => match Appending::claim(dir) {
                Ok(guard) => Some((dir.clone(), guard)),
                Err(e) => {
                    eprintln!(
                        "librarian: another process is appending to {}, so this one will \
                         only read — {e}",
                        dir.display()
                    );
                    None
                }
            },
            // No directory to write to, so nothing to claim: an in-memory log, which
            // is what every test uses.
            None => None,
        };
        let appends = data_dir.is_none() || writing.is_some();
        // **Re-reading is a read**, so it keeps the path whether or not the append
        // was claimed — a desk that lost the race still follows the log (#236).
        let read_from = data_dir.clone();

        let thread = std::thread::Builder::new()
            .name("librarian".into())
            .spawn(move || {
                let mut log = log;
                let mut held = held;
                // **Advanced where the log changes, and nowhere else** — #261. `Job::Say`,
                // `Job::Reread`, `Job::Walked` and `Job::Compact` are the four that change it;
                // everything else publishes from the catalogue it already has. And advanced
                // rather than refolded (#267): a rating is one fact applied in place, and the
                // snapshot `commit` leaves behind is this projection, not a second fold.
                let mut projected = projected;
                // **Playback state, not a fact.** It is not folded, not published
                // and never written to the log — the programme says what will play,
                // and what was played is a `RecordingPlayed` fact like any other.
                //
                // **Its modes are written down beside the log** — #257, #321,
                // `playback-programme.md` §9. Its entries are not: a queue is for now, and
                // a launch opens a fresh programme on its first play.
                let mut plan =
                    programme::durable::recall(read_from.as_deref(), device).unwrap_or_default();

                // **The walker's own channel, and not a clone of `rx`'s sender** — #260. A
                // thread holding a sender to the channel it reads from is a channel that never
                // closes, and this loop ends when its senders are dropped. Two receivers, one
                // select, and shutdown works exactly as before.
                let (walked_tx, walked_rx) = crossbeam_channel::unbounded::<Box<Walked>>();
                // **One walk at a time.** A second `Scan` while one runs would read 7,267 files
                // twice and race its own result; declining is what `scanning` already tells a
                // view is happening.
                let mut walking = false;
                // **Where each log was last read to** — #258, taken by `Desk::open` before this
                // thread existed. `log` was just parsed from those files, so a reread starts at
                // their ends rather than at nothing: the first library event costs a rating, not
                // the library.
                let mut ends = ends;

                loop {
                    let job = crossbeam_channel::select! {
                        recv(rx) -> got => match got {
                            Ok(job) => job,
                            // Every `Desk` is gone. The walker, if any, is detached and will
                            // find a closed channel when it finishes.
                            Err(_) => break,
                        },
                        recv(walked_rx) -> got => match got {
                            Ok(walked) => Job::Walked(walked),
                            // Cannot happen: this thread holds `walked_tx` for its whole life.
                            Err(_) => continue,
                        },
                    };
                    // **What moved is what the projection applied** — #269. A job that
                    // changes the log advances the projection, and `advance` reports the
                    // entries the facts it applied touched — so nothing here needs a copy
                    // of the log to compare against. That copy was 83.5 MB per rating.
                    let mut moved = Changed::Nothing;
                    let mut scanned = None;
                    let settled = match job {
                        Job::Say(say) => {
                            say(&mut log);
                            moved = changed_by(bring_up(
                                &mut projected,
                                log.records(),
                                read_from.as_deref(),
                                device,
                                now,
                            ));
                            if let Some((dir, appending)) = &writing {
                                // A failed commit is not fatal: the in-memory
                                // log is still right, and refusing the fact
                                // because the disk refused it would lose the
                                // rating as well as the write.
                                let _ = commit_projected(&mut log, &projected, dir, appending);
                                if !holds_records {
                                    log.shed();
                                }
                            }
                            None
                        }
                        Job::Holdings(fresh) => {
                            // Not a log change, but every locator may have
                            // moved and none of them is named here.
                            moved = Changed::Wide;
                            held = Arc::new(fresh);
                            None
                        }
                        // **A read, so it changes nothing and publishes nothing** —
                        // #256. A dropped receiver means the caller gave up, which is
                        // not this thread's problem.
                        Job::Records(reply) => {
                            // **Read from disk when they are not in hand** — #261. A follower
                            // holds no records; `Desk::records` is "the log", and answering
                            // with an empty set would be a lie rather than a cost.
                            let _ = reply.send(match holds_records {
                                true => log.records().clone(),
                                false => read_from
                                    .as_deref()
                                    .map(|dir| crate::model::durable::read_all(dir).0)
                                    .unwrap_or_default(),
                            });
                            None
                        }
                        // A read, like `Records`, and the reason it is not that one: it
                        // returns rows about a focus rather than the log, so the 83.5 MB
                        // never crosses the channel.
                        Job::History { focus, reply } => {
                            let answer = published.load();
                            // **The one thing a follower wants records for**, and it is already
                            // a question rather than a copy (#256): asked on a focus change and
                            // cached per focus, so reading the log for it is a cost a person
                            // pays when they open the panel.
                            // **Only the lines that mention the focus are parsed** —
                            // the log is the wire form, so the search runs on the text.
                            // 87 MB grepped against 280,000 records parsed and serialised
                            // again each: the difference between a K press and a wait.
                            let records = match holds_records {
                                true => None,
                                false => read_from.as_deref().map(|dir| {
                                    crate::model::durable::mentioning(
                                        dir,
                                        &focus.uuid().to_string(),
                                    )
                                }),
                            };
                            let _ = reply.send(
                                answer
                                    .library
                                    .facts_about(records.as_ref().unwrap_or(log.records()), focus),
                            );
                            None
                        }
                        // **Playback state, so it publishes nothing** — #257. The one
                        // thread that holds both the order and the fold that resolves a
                        // row to a path.
                        Job::Programme { ask, reply } => {
                            let answer = published.load();
                            // Asked before the ask is consumed, and acted on after — a
                            // reorder writes the same list in a different order, so what
                            // is worth writing down is decided by the ask rather than by
                            // comparing lists.
                            let mutating = ask.mutating();
                            let out = programme::answer(&mut plan, &answer.library, device, ask);
                            if mutating {
                                programme::durable::remember(&plan, read_from.as_deref(), device);
                            }
                            let _ = reply.send(out);
                            None
                        }
                        // **The scan runs here, and nothing waits on it.** It
                        // is the one job that can take tens of seconds — a
                        // cold pass re-reads every file — and the caller is a
                        // thread with a deadline.
                        //
                        // Published twice on purpose: once to say it started,
                        // so a view can show it, and once with the result.
                        // **The walk goes to its own thread** — #260. It reads 7,267 files on
                        // the real library, and every job behind it waited: a bare `Look`,
                        // which does no work at all, took 9.26s on the first call after a
                        // launch and 0.04s thereafter.
                        //
                        // Nothing here waits for it. What comes back is `Job::Walked`, and
                        // everything that needs the log happens there.
                        Job::Scan { roots, cache } => {
                            if walking {
                                eprintln!("scan: one is already running, so this one is declined");
                                None
                            } else {
                                walking = true;
                                // Published before the walk starts, so `scanning` is true for
                                // the whole of it rather than for the instant it takes to
                                // spawn.
                                published.store(Arc::new(fold(
                                    projected.catalogue(),
                                    log.records(),
                                    &held,
                                    device,
                                    now,
                                    Changed::Nothing,
                                    true,
                                    derives,
                                )));
                                let mut fresh = (*held).clone();
                                let back = walked_tx.clone();
                                // Detached: nothing joins it. It owns everything it touches,
                                // and a librarian that has gone leaves it a closed channel.
                                let started = std::thread::Builder::new()
                                    .name("gmuse-scan".into())
                                    .spawn(move || {
                                        let report =
                                            crate::operations::scan::scan(&mut fresh, &roots);
                                        let _ = back.send(Box::new(Walked {
                                            fresh,
                                            report,
                                            roots,
                                            cache,
                                        }));
                                    });
                                if started.is_err() {
                                    // **Said, and the flag cleared.** A scan that never starts
                                    // must not leave `walking` true, or nothing scans again.
                                    eprintln!("scan: could not start a walker thread");
                                    walking = false;
                                }
                                None
                            }
                        }

                        Job::Walked(walked) => {
                            walking = false;
                            let Walked {
                                mut fresh,
                                report,
                                roots,
                                cache,
                            } = *walked;
                            let _ = &mut fresh;
                            // **Persisted here, because the holdings are
                            // produced here.** Without it every launch is a
                            // cold pass: the read cache is what turns 24s into
                            // 0.3s, and it only exists if somebody wrote it.
                            //
                            // Never an empty one over a good one — that is how
                            // a working library becomes an empty one after a
                            // format bump, taking the roots with it.
                            if let Some(path) = &cache
                                && !(fresh.is_empty() && roots.is_empty())
                                && let Err(e) = crate::cache::save(path, &fresh, &roots, None)
                            {
                                eprintln!("cache: {e}");
                            }
                            // **And written down** — #237. Before this, a
                            // launch's scan produced holdings for the *fold* and
                            // nothing else, so the only thing that ever put them
                            // in the log was `gmuse shelf scan`. Which meant a
                            // process that does not scan — an attached view
                            // (#219) — could list a record and not reach it.
                            //
                            // Only when the set changed, which is #148's rule for
                            // the same fact in `populate::reconcile`: holdings
                            // supersede, so re-asserting an identical set folds to
                            // what is already there and a warm launch would grow
                            // the log by a record that says nothing.
                            // **Only what the library knows**, which is
                            // `populate::reconcile`'s rule and has to be this
                            // one's too: two writers of one superseding fact that
                            // disagree about its contents take turns adding and
                            // removing the difference, and the log grows by the
                            // disagreement on every pass. A file on disk that
                            // nobody imported is a *stranger* — `shelf import`
                            // finds it through the store, and holdings are about
                            // copies of records the library has.
                            //
                            // The projection is current — nothing appends between
                            // an advance and here — so this costs no fold (#267).
                            let known = projected.catalogue();
                            let asserting: std::collections::BTreeMap<_, _> = fresh
                                .iter()
                                .map(|h| {
                                    (
                                        Id::<crate::model::entity::Encoding>::of_audio(&h.audio),
                                        h.at.to_string_lossy().into_owned(),
                                    )
                                })
                                .filter(|(encoding, _)| known.encodings.contains_key(encoding))
                                .collect();
                            // **From the projection, not the log** — #269. The catalogue
                            // holds the last assertion per device; walking the records
                            // from the newest was the cheap way when they were in hand.
                            let standing =
                                projected.catalogue().holdings.get(&device).map(|a| &a.held);
                            match crate::operations::populate::worth_asserting(&asserting, standing)
                            {
                                crate::operations::populate::Assertion::Write => {
                                    log.assert_holdings(now, asserting);
                                    // **Advanced before the commit, not after it.** The
                                    // snapshot `commit_projected` leaves behind is this
                                    // projection, and one saved a fact behind the log it
                                    // is printed against is stale in the one way the print
                                    // cannot see. Found by a view that opened a locator
                                    // from the holdings *before* the scan's.
                                    bring_up(
                                        &mut projected,
                                        log.records(),
                                        read_from.as_deref(),
                                        device,
                                        now,
                                    );
                                    if let Some((dir, appending)) = &writing {
                                        // Same reasoning as `Job::Say`: a refused
                                        // disk is not a reason to lose the answer
                                        // in memory.
                                        let _ =
                                            commit_projected(&mut log, &projected, dir, appending);
                                        if !holds_records {
                                            log.shed();
                                        }
                                    }
                                }
                                crate::operations::populate::Assertion::Unchanged => {}
                                // **Said out loud, on the one channel this thread
                                // has.** It means the roots are almost certainly
                                // wrong, and the alternative is a library that
                                // silently stops being playable.
                                crate::operations::populate::Assertion::WouldEmpty { had } => {
                                    eprintln!(
                                        "scan: found no files the library knows, so its {had} \
                                     holdings were left alone — are the roots right? {roots:?}"
                                    )
                                }
                            }
                            scanned = Some(report);
                            moved = Changed::Wide;
                            held = Arc::new(fresh);
                            None
                        }
                        // **A re-read is not an append**, which is why it is
                        // here rather than behind `Appender`: parsing the file
                        // again is a fold's work, and `access-layers.md` §3a puts
                        // a derivation inside a read's reach.
                        // **Only what was appended** — #258. This parsed the whole log every
                        // time: 87 MB and 279,986 records on the real library, for a rating
                        // another client wrote, on every `library` event.
                        //
                        // The log is append-only, so a byte offset per file says what is new.
                        // A file that *shrank* was rewritten — `shelf compact` is the only
                        // thing that does that — and an offset into it now names the middle of
                        // something else, so that one is read whole.
                        // **A follower reloads the snapshot; an owner merges the tail** —
                        // #261. A follower holds no records, so there is nothing to merge into
                        // — and nothing to merge *from* either: the engine that appended also
                        // refreshed the snapshot (`commit`, #258), so the fold is already on
                        // disk. The tail is still read, because `Changed` has to be narrow: a
                        // rating another client wrote is one `Touched`, not a `Rebuild` (#223).
                        Job::Reread => {
                            if let Some(dir) = &read_from {
                                let (fresh, _whole) = reread(dir, device, now, &mut ends);
                                // **The tail is applied, whoever holds the log** — #269. A
                                // follower and an engine both hand the projection what was
                                // just read; a desk holding the whole log merges it in
                                // first, and one that does not sheds it again once the
                                // projection has it. Narrow either way, which is the
                                // point: a rating another client wrote is one `Touched`,
                                // not a `Rebuild` (#223), and a whole re-read is `Wide`
                                // only if something in it was.
                                log.merge(now, &fresh);
                                let in_hand = if holds_records { log.records() } else { &fresh };
                                moved = changed_by(bring_up(
                                    &mut projected,
                                    in_hand,
                                    Some(dir),
                                    device,
                                    now,
                                ));
                                if !holds_records {
                                    log.shed();
                                }
                            }
                            None
                        }
                        // **Not an append, and the only job that is not.**
                        // `facts::compact` keeps the newest holdings assertion per
                        // device and drops the rest; on the live library one of those
                        // is 957 KB, so what this reclaims is real. `commit` only
                        // ever adds, which is why this rewrites instead.
                        Job::Compact if !holds_records => {
                            // **Read back, compacted, rewritten, let go** — #269. The
                            // records are on disk and this is the one job that rewrites
                            // them, so it reads them for the duration and no longer.
                            if let Some((dir, appending)) = &writing {
                                let (mut all, _) = Instance::open(dir, device, now);
                                let was = all.records().len();
                                all.compact();
                                if all.records().len() != was {
                                    if let Err(e) = rewrite_all(&all, dir, appending) {
                                        eprintln!("compact: {e}");
                                    }
                                    ends = crate::model::durable::ends_in(dir);
                                }
                                projected = Projected::rebuild(all.records());
                                moved = Changed::Wide;
                            }
                            None
                        }
                        Job::Compact => {
                            let was = log.records().len();
                            log.compact();
                            // **Defensive, and known to be.** `compaction_cannot_change_what_
                            // the_library_says` in `model/round_trip.rs` is the invariant: a
                            // compact drops records nothing reads, so the catalogue it folds to
                            // is the same one. Refolded anyway — `advance` would say it is
                            // covered, which is the invariant and not a check of it — because
                            // the day that stops being true a stale catalogue would be
                            // published silently.
                            projected = Projected::rebuild(log.records());
                            if log.records().len() != was {
                                if let Some((dir, appending)) = &writing
                                    && let Err(e) = rewrite_all(&log, dir, appending)
                                {
                                    eprintln!("compact: {e}");
                                }
                                moved = Changed::Rebuild;
                            }
                            None
                        }
                        Job::Advance => None,
                        Job::Settled(reply) => Some(reply),
                    };
                    // **Only when something moved.** A job that changed
                    // nothing — a settle, an advance that was already caught
                    // up — must not republish, because `changed` describes the
                    // publication it rides on and republishing `Nothing` would
                    // erase what the job before it had to say. A reader that
                    // looked between the two would be told nothing happened.
                    if moved != Changed::Nothing {
                        published.store(Arc::new(fold(
                            projected.catalogue(),
                            log.records(),
                            &held,
                            device,
                            now,
                            moved,
                            false,
                            derives,
                        )));
                    }
                    if let Some(report) = scanned {
                        let _ = reports.send(report);
                    }
                    if let Some(reply) = settled {
                        // Dropped receiver means the waiter gave up, which is
                        // not this thread's problem.
                        let _ = reply.send(());
                    }
                }
            })
            .expect("librarian thread");

        Desk {
            device,
            current,
            scans,
            jobs: tx,
            appends,
            thread: Some(thread),
        }
    }

    /// **The same desk, with nothing to add to the log** — #219, I15, §4.4.
    ///
    /// For a view attached to an engine. It folds, which a read may do, and it
    /// has no [`Appender`], which is the whole difference: `say` and `scan` are
    /// not merely refused at one call site, they are unreachable.
    ///
    /// **It keeps `data_dir`, and that is not a leak.** The path is what
    /// [`Desk::reread`] needs to read the log again when the engine appends to it
    /// (#236). `commit` is reachable only from `Job::Say`, which a reading desk
    /// cannot queue — so the absent `Appender` is the whole mechanism, and an
    /// earlier version of this passed `None` as belt and braces before there was
    /// anything to read back.
    pub fn read_only(held: Holdings, device: Id<Device>, now: i64, data_dir: PathBuf) -> Desk {
        // **The snapshot, not the log** — #261. The engine refreshes it on every commit
        // (`refresh_snapshot`, #258), so a follower reads 5.7 MB of postcard where it used to
        // parse 87 MB of JSONL into **83.5 MB of records it has no use for**: production asks a
        // view's desk for `current`, `advance`, `settled`, `reread` and `history`, and only the
        // last of those wants a record at all.
        //
        // `reading` folds the log itself if the snapshot is stale or absent, so a first launch
        // beside an engine that has never committed is slow and correct rather than wrong.
        let projected = reading(&data_dir, device, now);
        // Empty, and it stays empty: a reading desk cannot `Say` — there is no `Appender` to
        // queue one — so nothing ever appends to this.
        let mut desk = Desk::spawn(
            Instance::new(device),
            projected,
            held,
            device,
            now,
            Some(data_dir),
            false,
            true,
        );
        desk.appends = false;
        desk
    }

    /// **Drop the superseded records nothing reads** — #218, #201.
    ///
    /// **Read the log again** — for a view following an engine (#236, #219).
    ///
    /// Returns immediately; the parse and the fold happen on the librarian
    /// thread, and what it found arrives through the next [`Desk::current`]. On
    /// the live library that is ~0.17s to parse 280,000 records and ~0.15s to
    /// fold them, which is why it is a job and not a read.
    ///
    /// **Not behind [`Appender`]**, because reading a file is not appending to
    /// it. An appending desk may call it too and nothing is lost: the fresh
    /// records are *merged*, so anything said here and not yet flushed survives.
    pub fn reread(&self) {
        let _ = self.jobs.send(Job::Reread);
    }

    /// The half that may add to the log, or `None` on a reading desk.
    ///
    /// **An `Option` rather than a bool**, so a caller that wants to append has
    /// to say what it does when it cannot. The same shape `Context::gapless`
    /// uses, and for the same reason: a capability that is absent should be
    /// absent in the type.
    pub fn appender(&self) -> Option<Appender<'_>> {
        self.appends.then_some(Appender { jobs: &self.jobs })
    }

    /// **Hand this desk to a follower**, keeping only the questions.
    ///
    /// Consuming rather than borrowing: there is no second handle left over that could
    /// still reach `programme`, which is the whole point of the narrowing.
    pub fn into_enquiries(self) -> Enquiries {
        Enquiries(self)
    }

    /// **A desk for a view whose library is entirely somewhere else** — #261.
    ///
    /// It folds nothing: no data directory, so no log to read, and no `Librarian` derived from
    /// the nothing it folds. It appends nothing either — `appends` is false, so `ui::record`
    /// finds no door here and goes to the engine, which is §4.4's rule.
    ///
    /// What it is still *for* is the shape of the rest of the view: `device`, the scan channel,
    /// and a `settled` that returns at once. An attached view keeps asking a desk those, and
    /// giving it one that answers emptily is smaller than teaching every caller it might not
    /// have one.
    pub fn elsewhere(device: Id<Device>) -> Desk {
        let mut desk = Desk::spawn(
            Instance::new(device),
            Projected::default(),
            Holdings::default(),
            device,
            0,
            None,
            false,
            false,
        );
        desk.appends = false;
        desk
    }

    /// A desk over an empty log that writes nothing to disk, for tests.
    ///
    /// It still appends — to its own in-memory log — because that is what the
    /// tests asserting on what a write did are for. `read_only` is the one that
    /// cannot.
    pub fn detached(device: Id<Device>) -> Desk {
        Desk::open(Instance::new(device), Holdings::default(), device, 0, None)
    }

    /// Which device this is. Held here because the log is, and `Instance` is
    /// on the far side of the channel.
    pub fn device(&self) -> Id<Device> {
        self.device
    }

    /// The latest published answer. One atomic load.
    pub fn current(&self) -> Arc<Answer> {
        self.current.load_full()
    }

    /// Publish again without changing anything.
    pub fn advance(&self) {
        let _ = self.jobs.send(Job::Advance);
    }

    /// Block until everything queued so far has been published.
    ///
    /// For a test asserting on what a write did, and for quitting, where the
    /// last rating has to reach the disk. Not for ordinary reads: a read that
    /// waits has put the fold back on the caller's thread by another route.
    pub fn settled(&self) {
        let (tx, rx) = unbounded();
        if self.jobs.send(Job::Settled(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

/// **The public side of the counter** — what a view may ask, and nothing else.
///
/// A `Desk` is where the rest of the program asks; this is what a *follower* holds.
/// The three-actor model (#257) gives every question a single owner, and two of the
/// answers on `Desk` belong to the librarian alone:
///
/// - **`programme(ask)`** — what plays next. That is the one thing #257 exists to give
///   a single owner, and a view holding a `Desk` was one call site away from being a
///   second decider. Nothing in `src/ui/` ever called it, which made it **latent
///   rather than actual** — and a rule that holds because nobody has broken it yet is
///   not a rule, it is a habit.
/// - **`compact()`** — rewriting the log, which is now behind [`Appender`] where its
///   doc always claimed it was.
///
/// `say`, `holdings` and `scan` are absent for the same reason they are on `Appender`:
/// a view that only reads is entitled to fold the log (I15) and not to add to it.
///
/// **Absence is the mechanism.** `Desk::appender` returns `None` on a reading desk,
/// which is a capability refused at a call site; this is one that cannot be named. The
/// difference matters because a refusal is a runtime branch somebody can forget to
/// take, and a missing method is a compile error.
///
/// ## What it is not
///
/// It is **not** read-only, and calling it that would be the same mistake #261 found in
/// `compact`'s doc. An attached view still appends its own plays and ratings through
/// [`Enquiries::appender`], and whether it may is `Desk`'s `appends` bool, unchanged.
/// What this narrows is *deciding*, not *writing*.
///
/// It owns the desk, so the librarian thread lives exactly as long as it did — the
/// drain-and-join on drop is `Desk`'s and is not bypassed.
pub struct Enquiries(Desk);

impl Enquiries {
    /// The latest published answer. One atomic load.
    pub fn current(&self) -> Arc<Answer> {
        self.0.current()
    }

    /// Which device this is.
    pub fn device(&self) -> Id<Device> {
        self.0.device()
    }

    /// Read the log again — for a view following an engine (#236, #219).
    pub fn reread(&self) {
        self.0.reread()
    }

    /// Publish again without changing anything.
    pub fn advance(&self) {
        self.0.advance()
    }

    /// Block until everything queued so far has been published.
    pub fn settled(&self) {
        self.0.settled()
    }

    /// What the library says happened to one thing, and who said it.
    pub fn history(&self, focus: crate::model::focus::Focus) -> Vec<crate::model::seam::Happened> {
        self.0.history(focus)
    }

    /// Every record the log holds — a clone, and an expensive one.
    pub fn records(&self) -> Option<std::collections::BTreeSet<crate::facts::Record>> {
        self.0.records()
    }

    /// The half that may add to the log, or `None` on a reading desk.
    pub fn appender(&self) -> Option<Appender<'_>> {
        self.0.appender()
    }

    /// What finished scans had to say.
    ///
    /// A borrow rather than the public field `Desk` exposes, because handing out the
    /// receiver would let a caller keep it past the desk it belongs to.
    pub fn scans(&self) -> &crossbeam_channel::Receiver<crate::operations::scan::ScanReport> {
        &self.0.scans
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        // Dropping the last sender ends the thread's `for job in rx`, and it
        // drains first — so a rating queued a moment before quit still reaches
        // the disk. The join is what makes that ordering observable.
        drop(std::mem::replace(&mut self.jobs, unbounded().0));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What moved, at the coarsest grain that is still true.
///
/// A notification saying only "something changed" makes every reader re-read
/// everything, which at 7,271 rows is the same as saying nothing. `Fact::blast`
/// already classifies each fact; this is that classification carried to
/// whoever is watching.
///
/// **A lattice**, which is what makes coalescing well-defined: merging two
/// notifications can only ever move up it, so a reader that missed some is
/// told something weaker than the truth and never something stronger.
///
/// ```text
/// Nothing  <  These(ids)  <  Wide  <  Rebuild
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Changed {
    /// Nothing arrived.
    #[default]
    Nothing,
    /// Exactly these entries, and nothing else.
    These(BTreeSet<Touched>),
    /// Something arrived whose reach is not derivable from the facts. Re-query
    /// whatever you display.
    Wide,
    /// Start again.
    Rebuild,
}

impl Changed {
    /// What a batch of records moved.
    pub fn of<'a>(records: impl IntoIterator<Item = &'a Record>) -> Changed {
        let mut out = Changed::Nothing;
        for record in records {
            out = out.and(match record.fact.blast() {
                Blast::Narrow => Changed::These(record.fact.touches().into_iter().collect()),
                Blast::Wide => Changed::Wide,
                Blast::Rebuild => Changed::Rebuild,
            });
        }
        out
    }

    /// Join, which is the coalescing rule: up the lattice, never down.
    ///
    /// Two sets union. Anything meeting `Wide` is `Wide`, because a reader
    /// cannot act on a partial list once part of the change is unlocatable —
    /// telling it the ids it *could* see would be worse than telling it to
    /// re-query, since it would stop looking.
    #[must_use]
    pub fn and(self, other: Changed) -> Changed {
        match (self, other) {
            (Changed::Rebuild, _) | (_, Changed::Rebuild) => Changed::Rebuild,
            (Changed::Wide, _) | (_, Changed::Wide) => Changed::Wide,
            (Changed::Nothing, one) | (one, Changed::Nothing) => one,
            (Changed::These(mut a), Changed::These(b)) => {
                a.extend(b);
                Changed::These(a)
            }
        }
    }
}

/// **The right to append to a log, taken from the operating system** — #218.
///
/// §4.4 has always said the librarian is "the process's single appender", and
/// nothing enforced it. It was reachable: `gmuse shelf import --write` opens the log
/// and appends while an engine holds the same one, and they share a device id
/// because it comes from `machine_id`.
///
/// **Measured, because the consequence is worse than a race.** `Record` implements
/// `Ord` over the stamp alone while deriving `Eq` over both fields, so a
/// `BTreeSet<Record>` treats two records with one stamp as *the same record* and
/// keeps the first. Each process's clock starts its counter at 0 within a
/// millisecond, so an import writing nine facts in one millisecond (counters 0–8)
/// and an engine rating something in that same millisecond (counter 0) collide —
/// and one fact is gone at the next fold. #238 makes that union lossless; this makes
/// it unreachable.
///
/// **A guard, so the right is a value rather than a convention.** [`commit`] takes
/// one by reference, so a caller that has not asked cannot write — and the asking
/// is where the refusal belongs, since that is the moment there is still something
/// useful to say.
///
/// Lives beside the **log** rather than beside a socket: two engines with different
/// sockets and one data directory would be two appenders as surely as an engine and
/// a CLI are.
pub struct Appending {
    _lock: crate::lock::Lock,
}

impl Appending {
    /// Claim the right to append to the log in `data_dir`.
    ///
    /// Held for as long as the value lives, which for the engine is its whole run
    /// and for a `shelf` subcommand is the operation.
    pub fn claim(data_dir: &std::path::Path) -> Result<Appending, crate::lock::LockError> {
        Ok(Appending {
            _lock: crate::lock::acquire(&data_dir.join("append.lock"))?,
        })
    }
}

/// **Write each device's log out again from what the instance now holds** — #218.
///
/// The counterpart to [`commit`], for the one operation that *removes*: compacting
/// drops superseded records, and a file you can only append to cannot express that.
///
/// Per file rather than all-or-nothing, because each device's log holds that device's
/// records and the fold is the same whichever subset has been compacted — so a
/// half-finished run is simply finished by the next one.
///
/// Takes an [`Appending`] for the same reason [`commit`] does, and more so: a process
/// that may not add to a log certainly may not rewrite it.
pub fn rewrite_all(
    log: &Instance,
    data_dir: &std::path::Path,
    _appending: &Appending,
) -> Result<usize, LogError> {
    let mut devices: std::collections::BTreeSet<Id<Device>> = Default::default();
    for record in log.records() {
        devices.insert(record.stamp.device);
    }
    let mut total = 0;
    for each in devices {
        let mine: std::collections::BTreeSet<_> = log
            .records()
            .iter()
            .filter(|r| r.stamp.device == each)
            .cloned()
            .collect();
        total += crate::model::durable::rewrite(
            &crate::model::durable::log_path(data_dir, each),
            &mine,
        )?;
    }
    // **Compaction changes the log as much as an append does** — #258. Same records,
    // different bytes, so `LogPrint` would not notice on its own.
    refresh_snapshot(&Projected::rebuild(log.records()), data_dir);
    Ok(total)
}

/// Persist what a named operation appended. **The one door.**
///
/// [`Instance::flush`] is crate-private, so this is the only way facts reach
/// disk: the binary crate cannot write at all except by calling this, which
/// makes "one appender" a property of the build rather than of everyone's
/// good intentions.
///
/// **And now of the operating system too** (#218): it takes an [`Appending`], which
/// only one process can hold for a given log.
///
/// **And it refreshes the projection snapshot** — #258.
///
/// It did not, and said why: *"the snapshot lives at one fixed path under the cache
/// directory while the log is named by a parameter, so a write against any other data
/// directory — every test that applies a proposal — would overwrite the snapshot of the
/// real library with its own. Refreshing here needs the snapshot keyed by the log it
/// describes first."* It is keyed now, so this is safe to do and worth doing.
///
/// **Why here and not in the reader.** A reader that finds a stale snapshot folds the
/// log — 190 ms and 83.5 MB of records for the real library — and then has nowhere
/// sensible to write the result back to, because it may not hold the appender and two
/// readers racing to save would each write a different moment. The writer knows a write
/// happened, holds the `Appending` that proves nobody else is writing, and has the
/// folded state in hand. It is the only place that can leave a current snapshot behind.
///
/// **Best effort, after the flush.** A snapshot is derived: failing to write one costs
/// the next reader a fold and nothing else, so it must not turn a successful append into
/// an error. The flush's count is what the caller asked for and is returned unchanged.
pub fn commit(
    log: &mut Instance,
    data_dir: &std::path::Path,
    _appending: &Appending,
) -> Result<usize, LogError> {
    let wrote = log.flush(data_dir)?;
    refresh_snapshot(&Projected::rebuild(log.records()), data_dir);
    Ok(wrote)
}

/// Leave a snapshot that matches the log as it now stands — #258.
///
/// Separate so [`rewrite_all`] can call it too: compacting changes the log as much as
/// appending does, and a snapshot describing the pre-compaction file would be stale in
/// the one way `LogPrint` cannot see — same records, different bytes on disk.
fn refresh_snapshot(projected: &Projected, data_dir: &std::path::Path) {
    crate::cache::save_projection(
        &crate::cache::projection_path(data_dir),
        &crate::cache::LogPrint::of(data_dir),
        projected,
    );
}

/// [`commit`] for the thread that already holds the projection — #267.
///
/// The thread advanced it when the fact was said, so the snapshot it leaves behind is
/// that projection and not a second fold of the log. `commit` below folds because its
/// callers — `shelf` operations, `apply` — hold a log and nothing else, and each is one
/// process that exits.
pub(crate) fn commit_projected(
    log: &mut Instance,
    projected: &Projected,
    data_dir: &std::path::Path,
    _appending: &Appending,
) -> Result<usize, LogError> {
    let wrote = log.flush(data_dir)?;
    refresh_snapshot(projected, data_dir);
    Ok(wrote)
}

/// The projection as it stands, for a read.
///
/// **Snapshot first.** A print of the log files is one `stat` each and decides
/// on its own whether the fold is current, so a caught-up read never opens the
/// log — parsing is the expensive half and caching only the fold would cache
/// the cheap one.
///
/// **It never scans.** A fold is a derivation and a read may do it; a scan is
/// a discovery and a read may not (`access-layers.md` §3a). A read that walks
/// the disk answers with what the tags say rather than what the library
/// recorded, which is the one thing the library is for.
pub fn reading(data_dir: &std::path::Path, device: Id<Device>, now: i64) -> Projected {
    let at = crate::cache::projection_path(data_dir);
    let print = crate::cache::LogPrint::of(data_dir);
    match crate::cache::current_projection(&at, &print) {
        Some(ready) => ready,
        None => {
            // **A fold from nothing, and named as one.** The snapshot was absent
            // or behind, so there is nothing to advance from; `advance` on an
            // empty projection would apply 280,000 facts one at a time to reach
            // what one fold reaches.
            let (log, _) = Instance::open(data_dir, device, now);
            let folded = Projected::rebuild(log.records());
            crate::cache::save_projection(&at, &print, &folded);
            folded
        }
    }
}

/// **Advance the projection from what is in hand, and from the disk when that is not
/// enough** — #269.
///
/// `fresh` is whatever the caller has: the whole log for a desk that holds one, the tail
/// it just read or appended for one that does not. `apply` takes it either way and refuses
/// when a fact cannot be applied in place — a merge, a slower clock's record — and then
/// the whole log is the only thing to refold from. A desk holding it refolds from what it
/// holds; one that does not reads the files for the purpose and lets them go again.
///
/// `Refused` with nowhere to read from cannot happen in production — a desk with no
/// directory holds its whole log in `fresh` — and is answered by a refold of `fresh`,
/// which is what `advance` did before this existed.
fn bring_up(
    projected: &mut Projected,
    fresh: &BTreeSet<crate::facts::Record>,
    read_from: Option<&std::path::Path>,
    device: Id<Device>,
    now: i64,
) -> crate::projection::Advanced {
    match projected.apply(fresh) {
        crate::projection::Advanced::Refused(_) => {
            let mut whole = match read_from {
                Some(dir) => Instance::open(dir, device, now).0.records().clone(),
                None => BTreeSet::new(),
            };
            whole.extend(fresh.iter().cloned());
            *projected = Projected::rebuild(&whole);
            crate::projection::Advanced::Folded
        }
        done => done,
    }
}

/// **What a publish says moved, from what the projection did** — #269.
///
/// `advance` applied the facts in place and knows what they touched, or it refolded
/// because one of them was wide or from below the watermark — and a reader told `Wide`
/// re-queries whatever it displays, which is right for both. `AlreadyThere` is the
/// case where a job changed nothing: a scan that found what was already asserted.
///
/// This replaced a before-picture of the log taken before every `Say` — 83.5 MB on the
/// real library, cloned per rating, and the reason the engine's resident set sat at
/// three times its live heap (#255).
fn changed_by(advanced: crate::projection::Advanced) -> Changed {
    match advanced {
        crate::projection::Advanced::AlreadyThere => Changed::Nothing,
        crate::projection::Advanced::Folded | crate::projection::Advanced::Refused(_) => {
            Changed::Wide
        }
        crate::projection::Advanced::Applied(touched) => {
            Changed::These(touched.into_iter().collect())
        }
    }
}

/// **What has been appended to a data directory since it was last read** — #258.
///
/// Tails every log it can and reads whole any it cannot. `ends` is updated in place, so the
/// next call starts where this one stopped.
///
/// **A file that shrank is read whole, and one that is new is read whole.** The first is a
/// compact, which rewrites; the second is another device's log appearing, which has no
/// history here. Both are rare and both are correct at full price.
fn reread(
    dir: &std::path::Path,
    device: Id<Device>,
    now: i64,
    ends: &mut crate::model::durable::Ends,
) -> (BTreeSet<crate::facts::Record>, bool) {
    let mut fresh = BTreeSet::new();
    let mut whole = false;

    for path in crate::model::durable::logs_in(dir) {
        // **A file we have no offset for starts at zero**, which reads all of it *through the
        // tail* — so `Changed` stays per-fact narrow (#223) instead of collapsing to `Wide`.
        //
        // It did force a whole read, and that cost the narrowness the lattice exists for: a
        // rating another client wrote is one `Touched`, and a view told `Wide` re-queries
        // everything it draws. Only a file that *shrank* has to be read whole, because an
        // offset into a rewritten log names the middle of something else.
        let from = ends
            .iter()
            .find(|(at, _)| *at == path)
            .map(|(_, n)| *n)
            .unwrap_or(0);
        match crate::model::durable::read_from(&path, from) {
            Some((records, _damage, to)) => {
                fresh.extend(records);
                match ends.iter_mut().find(|(at, _)| *at == path) {
                    Some((_, n)) => *n = to,
                    None => ends.push((path, to)),
                }
            }
            // Unknown file, or one that was rewritten.
            None => whole = true,
        }
    }

    if whole {
        // **Everything, and the offsets taken again from the result.** Reading the file
        // whole and then trusting an old offset would skip whatever arrived in between.
        let (all, _) = Instance::open(dir, device, now);
        fresh.extend(all.records().iter().cloned());
        *ends = crate::model::durable::ends_in(dir);
    }
    // **Whether everything was re-read**, because that decides whether the caller has to
    // compare: a tail is only-new by construction, a whole file is not.
    (fresh, whole)
}

/// The one fold, and the only place it happens.
#[allow(clippy::too_many_arguments)]
fn fold(
    // **The catalogue is held, not folded here** — #261. The thread refreshes it where the log
    // changes; a publish that changes nothing — `Advance`, new holdings, the "scanning" answer
    // a scan puts up before it starts — used to refold 280,000 records to say so.
    //
    // It is also what lets a reading desk exist without the records: its catalogue comes from
    // the projection snapshot, which the engine refreshes on every commit.
    catalogue: &Catalogue,
    records: &BTreeSet<crate::facts::Record>,
    held: &Arc<Holdings>,
    device: Id<Device>,
    now: i64,
    changed: Changed,
    scanning: bool,
    // **Whether anything will read `Answer::library`** — #261.
    //
    // `librarian_from` is 26.5 MB on the real library, built on top of the 11.8 MB catalogue it
    // derives from, and a view attached to an engine reads none of it: its rows come over the
    // socket (`ui::holding_remote`). What it still needs from a fold is `listened` — the
    // ratings and the plays — which is the catalogue itself.
    //
    // So this is not an optimisation of the fold; it is not folding the half nobody asked for.
    derives: bool,
) -> Answer {
    Answer {
        library: if derives {
            crate::bridge::librarian_from(catalogue, held, records, device, now)
        } else {
            Librarian::default()
        },
        // **The part of the fold that answers about listening**, not the fold — #261. The
        // field's own note has always said a holder that wants only this should be able to keep
        // it "without pinning the whole fold", and while it was an `Arc<Catalogue>` that was
        // simply untrue: it pinned all of it. 2.7 MB against 11.8.
        listened: Arc::new(crate::projection::heard::Heard::of(catalogue)),
        asserted: catalogue.holdings.keys().copied().collect(),
        changed,
        holdings: Arc::clone(held),
        scanning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::Fact;
    use crate::model::entity::{Artist, Recording};

    fn device() -> Id<Device> {
        Id::derived(b"laptop")
    }

    fn desk() -> Desk {
        Desk::detached(device())
    }

    /// **A reading desk folds and cannot add** — #219, I15, §4.4.
    ///
    /// Both halves matter. I15 lets a view fold the log directly, which is what
    /// keeps browsing off the socket, so a reading desk that could not read would
    /// be useless. What it must not do is append, because
    /// `durable::log_path(data_dir, device)` is one file per device and the device
    /// comes from `machine_id` — two processes on one machine are one file with
    /// two `flushed` watermarks and two stamp counters, which breaks what
    /// `Stamp.device` is documented to guarantee.
    ///
    /// The absent `Appender` is the mechanism. A bool consulted at each call site
    /// is what this replaced, and it only ever covered the call sites that
    /// remembered to ask.
    #[test]
    fn a_reading_desk_reads_the_library_and_has_nothing_to_append_with() {
        let dir = std::env::temp_dir().join("gmuse-reading-desk");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let song = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(21));
        let mut log = Instance::new(device());
        log.append_fact(
            1_000,
            Fact::RecordingRated {
                recording: song,
                stars: Some(4),
            },
        );
        log.flush(&dir).expect("write the log");

        // **Pointed at a directory, not handed a log** — #261. A reading desk follows the
        // projection snapshot the engine refreshes on commit, and folds the log itself when
        // there is not one yet, which is this case.
        let reading = Desk::read_only(Holdings::default(), device(), 0, dir.clone());
        assert!(
            reading.appender().is_none(),
            "there is nothing to append with, which is the whole difference"
        );
        assert_eq!(
            reading.current().listened.ratings.get(&song).copied(),
            Some(4),
            "it did not read the library it was pointed at"
        );

        // The other side, or the assertion above would pass on a `Desk` that
        // never appends at all.
        assert!(
            Desk::detached(device()).appender().is_some(),
            "an ordinary desk is the appender"
        );
    }

    /// **A job that changed nothing does not erase what the last one said.**
    ///
    /// `changed` rides on the publication it describes, so a settle or a
    /// caught-up advance republishing `Nothing` would tell a reader that
    /// looked between them that nothing had happened. Found by a test that
    /// asserted the scan's `Wide` and got `Nothing`, because `settled` had
    /// published over it.
    #[test]
    fn a_no_op_job_does_not_overwrite_what_moved() {
        let desk = desk();
        let song = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(11));
        desk.appender()
            .expect("a test desk appends")
            .say(move |log| {
                log.append_fact(
                    1_000,
                    Fact::RecordingRated {
                        recording: song,
                        stars: Some(5),
                    },
                );
            });
        desk.settled();

        // Several no-ops, any one of which used to wipe it.
        desk.advance();
        desk.settled();
        desk.advance();
        desk.settled();

        assert_eq!(
            desk.current().changed,
            Changed::These([Touched::Recording(song)].into_iter().collect()),
            "a no-op job republished over the rating"
        );
    }

    /// A scan runs on the librarian thread and reports back through a
    /// channel, leaving its result in the published holdings.
    ///
    /// **That it does not block is structural, not asserted here.** `scan`
    /// returns `()` and the report arrives on `scans`, so there is nothing a
    /// caller could wait on by accident. A test that tried to prove the
    /// timing would either race the thread or need a root big enough to be
    /// slow, and a racy test is worse than a stated one.
    #[test]
    fn a_scan_reports_through_the_channel_and_lands_in_the_holdings() {
        let dir = std::env::temp_dir().join("gmuse-librarian-scan");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let desk = desk();
        assert!(desk.scans.try_recv().is_err(), "nothing has scanned yet");

        desk.appender()
            .expect("a test desk appends")
            .scan(vec![dir.clone()], None);

        // **The report is the completion signal, not `settled`** — #260. A scan's *job* now
        // only starts a walker; `settled` drains the job queue and returns while the disk is
        // still being read, which is the whole point. Waiting on `scans` is what the doc above
        // has always said a caller does.
        assert!(
            desk.scans
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok(),
            "the scan never reported, so it never ran"
        );
        // And the holdings it found are published, which happens on the librarian thread after
        // the walk comes back.
        desk.settled();
        let answer = desk.current();
        assert!(!answer.scanning, "it finished, so it should say so");
        assert_eq!(
            answer.changed,
            Changed::Wide,
            "a scan may move any locator and names none of them"
        );
    }

    /// **A scan with nowhere to write leaves no cache.** The guard that
    /// matters is the other one — never an empty cache over a good one — but
    /// this is the half a test can reach without a real library.
    #[test]
    fn a_scan_with_no_cache_path_writes_nothing() {
        let dir = std::env::temp_dir().join("gmuse-librarian-nocache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let desk = desk();
        desk.appender()
            .expect("a test desk appends")
            .scan(vec![dir.clone()], None);
        desk.settled();

        let wrote: Vec<_> = std::fs::read_dir(&dir)
            .expect("readable")
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(
            wrote.is_empty(),
            "a scan wrote {wrote:?} with no cache path"
        );
    }

    /// **One appender, and the compiler holds most of it.** `Instance::flush`
    /// is crate-private, so `src/main.rs` — a separate crate — cannot write at
    /// all except through `commit`. What the compiler cannot hold is the
    /// inside of this crate, where `flush` is still reachable, so that half is
    /// asserted here.
    ///
    /// Against the source, because no type can carry it: `flush` is an
    /// ordinary method and any module could call one.
    /// **The history is a question the log's owner answers** — #256.
    ///
    /// It used to be a field: every fold carried a clone of the whole log so the info
    /// panel could scan it — **75.5 MB of the 102 MB** a fold of the real library kept,
    /// for a surface opened deliberately and cached per focus.
    ///
    /// **Both halves asserted.** That the door returns the facts about the thing asked
    /// about, and that it does not return the facts about something else — a `facts_about`
    /// that ignored its focus would pass the first.
    #[test]
    fn the_history_of_one_thing_comes_from_the_desk() {
        let desk = Desk::detached(crate::fixture::device());
        let asked = crate::model::id::Id::derived(b"the-one-asked-about");
        let other = crate::model::id::Id::derived(b"a-different-recording");
        desk.appender()
            .expect("a detached desk appends")
            .say(move |log| {
                log.rate(100, asked, Some(4));
                log.rate(110, other, Some(1));
            });
        desk.settled();

        // **The instrument is attached**: a fold that recorded neither rating would give
        // an empty history for both, and the second assertion below would pass.
        assert_eq!(
            desk.current().library.record_count,
            2,
            "the facts never landed, so there is no history to be right about"
        );

        let mine = desk.history(crate::model::focus::Focus::Recording(asked));
        assert!(
            !mine.is_empty(),
            "the desk knows the fact and would not say so"
        );
        assert!(
            mine.iter().all(|h| h.name.contains("Rated")),
            "something other than the rating came back: {mine:?}"
        );

        let theirs = desk.history(crate::model::focus::Focus::Recording(other));
        assert_eq!(
            theirs.len(),
            mine.len(),
            "the other recording has one fact too"
        );
        assert_ne!(
            mine.first().map(|h| h.at),
            theirs.first().map(|h| h.at),
            "both focuses got the same rows, so the focus is being ignored"
        );
    }

    /// **A write leaves a snapshot the next reader can use** — #258.
    ///
    /// `commit` used to leave the snapshot stale, so the first rating of a session sent
    /// every reader back to parsing the log — 190 ms and 83.5 MB of records for the real
    /// library, to rebuild what a 5.7 MB file already said.
    ///
    /// **Asserted by the snapshot being *current*, not by it existing.** A file left
    /// over from before the write is the exact failure this fixes, and it is on disk
    /// either way — so the test reads it back and checks `LogPrint` accepts it against
    /// the log as it now stands, which is the question a reader asks.
    #[test]
    fn a_commit_leaves_a_snapshot_a_reader_can_use() {
        let dir = std::env::temp_dir().join(format!("gmuse-258-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        let device = crate::fixture::device();

        let appending = Appending::claim(&dir).expect("nothing else holds this");
        let mut log = Instance::new(device);
        log.rate(100, crate::model::id::Id::derived(b"a-recording"), Some(5));
        let wrote = commit(&mut log, &dir, &appending).expect("commit");

        // **The instrument is attached.** If nothing was appended there is nothing for a
        // snapshot to be current *about*, and every assertion below would hold trivially.
        assert!(wrote > 0, "commit wrote no records, so this proves nothing");

        let at = crate::cache::projection_path(&dir);
        let print = crate::cache::LogPrint::of(&dir);
        let loaded = crate::cache::current_projection(&at, &print);
        assert!(
            loaded.is_some(),
            "a reader would have folded the log instead of loading {at:?}"
        );

        // And it describes the write, rather than the empty log before it.
        let projected = loaded.expect("just checked");
        assert!(
            !projected.catalogue().ratings.is_empty(),
            "the snapshot is current by `LogPrint` and does not contain the rating that \
             was just committed — which would make it worse than a stale one"
        );

        // **Two data directories do not share a snapshot** (#258's blocker). The whole
        // reason `commit` refused to do this was one fixed path; keying by the log is
        // what made it safe, so that is asserted rather than assumed.
        let other = dir.join("elsewhere");
        std::fs::create_dir_all(&other).expect("scratch");
        assert_ne!(
            crate::cache::projection_path(&dir),
            crate::cache::projection_path(&other),
            "two logs would overwrite each other's snapshot, which is what stopped \
             `commit` refreshing one in the first place"
        );

        drop(appending);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_but_commit_puts_facts_on_disk() {
        let mut offenders = Vec::new();
        let mut stack = vec![std::path::PathBuf::from("src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("src is readable").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                // The log's own module defines `flush`; this one is the door.
                let name = path.to_string_lossy().replace('\\', "/");
                if name.ends_with("model/instance.rs") || name.ends_with("librarian/mod.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("readable");
                let body = match text.find("#[cfg(test)]") {
                    Some(at) => &text[..at],
                    None => &text[..],
                };
                for (n, line) in body.lines().enumerate() {
                    // `flush` is also a resampler method and a writer method;
                    // only the log's takes a data directory.
                    if line.contains(".flush(data_dir")
                        || line.contains(".flush(&loaded.data_dir")
                        || line.contains(".flush(&dir)")
                    {
                        offenders.push(format!("{name}:{}", n + 1));
                    }
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "these write to the log without going through `commit`: {offenders:?}"
        );
    }

    /// A reader holds its answer while the next one is published beside it.
    /// This is what lets the draw loop take a fold and keep drawing from it.
    #[test]
    fn an_answer_already_taken_survives_the_next_publication() {
        let desk = desk();
        let before = desk.current();

        desk.appender().expect("a test desk appends").say(|log| {
            log.append_fact(
                1_000,
                Fact::RecordingCatalogued {
                    recording: Id::<Recording>::from_uuid(uuid::Uuid::from_u128(1)),
                    title: "Xtal".into(),
                    artist: Id::<Artist>::derived(b"aphex twin"),
                },
            );
        });
        desk.settled();
        let after = desk.current();

        assert!(
            before.library.recordings().next().is_none(),
            "the answer taken first was rewritten underneath its holder"
        );
        assert_eq!(after.library.recordings().count(), 1, "the new one has it");
        assert!(
            !Arc::ptr_eq(&before, &after),
            "the same allocation was mutated rather than replaced"
        );
    }

    /// Writes arrive in the order they were sent, which is what makes a queue
    /// an acceptable substitute for a lock: two ratings on one recording must
    /// not land backwards.
    #[test]
    fn what_is_said_first_is_applied_first() {
        let desk = desk();
        let rec = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(2));
        for title in ["first", "second", "third"] {
            desk.appender()
                .expect("a test desk appends")
                .say(move |log| {
                    log.append_fact(
                        1_000,
                        Fact::RecordingCatalogued {
                            recording: rec,
                            title: title.into(),
                            artist: Id::<Artist>::derived(b"someone"),
                        },
                    );
                });
        }
        desk.settled();

        assert_eq!(
            desk.current().library.row(rec).map(|r| r.title).as_deref(),
            Some("third"),
            "last writer did not win, so the queue reordered"
        );
    }

    /// Quitting does not lose what was queued. A rating appended a moment
    /// before exit is still on the librarian thread, so `Drop` draining the
    /// queue before it joins is the only thing between it and the disk.
    /// **A reread publishes a catalogue that includes what arrived** — #261.
    ///
    /// The thread keeps its catalogue now and refreshes it where the log changes. A refresh
    /// forgotten publishes a **stale** catalogue: every view draws what was true a moment ago
    /// and nothing says so.
    ///
    /// **The log arrives while the desk is running**, which is the real case (#236: the engine
    /// appends and a view learns from the `library` topic) — and it has to be, because the tail
    /// offsets are taken from the files that exist when the desk starts. A first version wrote
    /// the log *before* the desk and read nothing: see `Desk::open` on that contract.
    #[test]
    fn a_reread_publishes_a_catalogue_that_includes_what_arrived() {
        let dir = std::env::temp_dir().join("gmuse-librarian-reread-cat");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rec = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(77));
        let desk = Desk::open(
            Instance::new(device()),
            Holdings::default(),
            device(),
            2_000,
            Some(dir.clone()),
        );
        assert!(
            !desk.current().listened.ratings.contains_key(&rec),
            "the desk started with the rating, so the reread below proves nothing"
        );

        // Somebody else's process appends — which is what a view's reread is for.
        let mut theirs = Instance::new(device());
        theirs.rate(1_000, rec, Some(5));
        theirs.flush(&dir).expect("write the log");

        desk.reread();
        desk.settled();

        assert_eq!(
            desk.current().listened.ratings.get(&rec).copied(),
            Some(5),
            "the published catalogue does not have what the reread merged — it is stale"
        );
    }

    /// **A scan publishes the holdings it asserted** — #261, the `Job::Walked` refresh.
    #[test]
    fn a_scan_publishes_the_holdings_it_asserted() {
        let dir = std::env::temp_dir().join("gmuse-librarian-scan-cat");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let desk = Desk::open(
            Instance::new(device()),
            Holdings::default(),
            device(),
            1_000,
            Some(dir.clone()),
        );
        assert!(
            !desk.current().asserted.contains(&device()),
            "the desk already asserts holdings, so this proves nothing"
        );

        desk.appender()
            .expect("a test desk appends")
            .scan(vec![dir.clone()], None);
        desk.scans
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the scan reported");
        desk.settled();

        assert!(
            desk.current().asserted.contains(&device()),
            "the scan asserted holdings and the published catalogue does not show them"
        );
    }

    #[test]
    fn dropping_the_desk_flushes_what_was_still_queued() {
        let dir = std::env::temp_dir().join("gmuse-librarian-drop");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rec = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(3));
        {
            let desk = Desk::open(
                Instance::new(device()),
                Holdings::default(),
                device(),
                1_000,
                Some(dir.clone()),
            );
            desk.appender()
                .expect("a test desk appends")
                .say(move |log| {
                    log.append_fact(
                        1_000,
                        Fact::RecordingCatalogued {
                            recording: rec,
                            title: "Aisatsana".into(),
                            artist: Id::<Artist>::derived(b"aphex twin"),
                        },
                    );
                });
            // Deliberately no `settled()`. Drop is the thing under test.
        }

        let (back, damage) = Instance::open(&dir, device(), 2_000);
        assert!(damage.is_empty(), "the log came back damaged: {damage:?}");
        assert!(
            back.records().iter().any(|r| matches!(
                &r.fact,
                Fact::RecordingCatalogued { recording, .. } if *recording == rec
            )),
            "a fact queued at quit never reached the disk"
        );
    }
}

#[cfg(test)]
mod change_tests {
    //! The lattice, and what a fact says it reached.

    use super::*;
    use crate::facts::Fact;
    use crate::model::entity::{Artist, Recording};

    fn rec(n: u128) -> Touched {
        Touched::Recording(Id::from_uuid(uuid::Uuid::from_u128(n)))
    }

    fn these(ids: impl IntoIterator<Item = Touched>) -> Changed {
        Changed::These(ids.into_iter().collect())
    }

    /// One edge per case, because the join is what makes coalescing safe and
    /// a wrong edge is silent: a reader told `These` when the truth was `Wide`
    /// stops looking for what it was not told about.
    #[test]
    fn the_join_only_ever_moves_up_the_lattice() {
        assert_eq!(Changed::Nothing.and(Changed::Nothing), Changed::Nothing);
        assert_eq!(Changed::Nothing.and(these([rec(1)])), these([rec(1)]));
        assert_eq!(these([rec(1)]).and(Changed::Nothing), these([rec(1)]));
        assert_eq!(
            these([rec(1)]).and(these([rec(2)])),
            these([rec(1), rec(2)]),
            "two sets union"
        );
        assert_eq!(these([rec(1)]).and(Changed::Wide), Changed::Wide);
        assert_eq!(Changed::Wide.and(these([rec(1)])), Changed::Wide);
        assert_eq!(Changed::Wide.and(Changed::Wide), Changed::Wide);
        assert_eq!(Changed::Wide.and(Changed::Rebuild), Changed::Rebuild);
        assert_eq!(these([rec(1)]).and(Changed::Rebuild), Changed::Rebuild);
        assert_eq!(Changed::Rebuild.and(Changed::Nothing), Changed::Rebuild);
    }

    /// **A narrow fact names what it reached**, which is the definition of
    /// narrow rather than a property of it.
    #[test]
    fn a_narrow_fact_names_exactly_what_it_touched() {
        let song = Id::<Recording>::from_uuid(uuid::Uuid::from_u128(7));
        let fact = Fact::RecordingRated {
            recording: song,
            stars: Some(4),
        };
        assert_eq!(fact.blast(), Blast::Narrow);
        assert_eq!(fact.touches(), vec![Touched::Recording(song)]);
    }

    /// **And a wide one does not claim to.** `ArtistMerged` hands over two ids
    /// and leaves "every row crediting the loser" to be found, so a
    /// notification built from it must send the reader back to the library
    /// rather than handing it a list that looks complete.
    #[test]
    fn a_wide_fact_is_reported_wide_however_many_ids_it_mentions() {
        let fact = Fact::ArtistMerged {
            loser: Id::<Artist>::derived(b"afx"),
            winner: Id::<Artist>::derived(b"aphex twin"),
        };
        assert_eq!(fact.blast(), Blast::Wide);
        assert!(
            !fact.touches().is_empty(),
            "it does mention ids — that is the trap"
        );

        let clock = crate::model::clock::HybridClock::new(Id::derived(b"laptop"));
        let mut clock = clock;
        let records: BTreeSet<Record> = [fact]
            .into_iter()
            .map(|fact| Record {
                stamp: clock.stamp(1_000),
                fact,
            })
            .collect();
        assert_eq!(
            Changed::of(&records),
            Changed::Wide,
            "the ids it mentions were reported as the ids it changed"
        );
    }

    /// The largest fact in the log is narrow, and this is why: it names every
    /// encoding it touches.
    #[test]
    fn holdings_names_every_encoding_it_asserts() {
        let one = Id::<crate::model::entity::Encoding>::derived(b"one");
        let two = Id::<crate::model::entity::Encoding>::derived(b"two");
        let fact = Fact::HoldingsAsserted {
            device: Id::derived(b"laptop"),
            held: [(one, "/a".to_string()), (two, "/b".to_string())]
                .into_iter()
                .collect(),
        };
        assert_eq!(fact.blast(), Blast::Narrow);
        let touched = fact.touches();
        assert!(touched.contains(&Touched::Encoding(one)));
        assert!(touched.contains(&Touched::Encoding(two)));
    }
}

#[cfg(test)]
mod what_a_write_costs {
    //! **What one appended fact costs the librarian** — #223.
    //!
    //! `just bench-write`. The figure that mattered before the engine existed
    //! was a full rebuild (#123, `just bench-fold`), because a refold happened
    //! when somebody asked for one. Over the socket any client may write at any
    //! time and every connected view's `library` event waits on the publish, so
    //! the cost of *one write* is now its own number.
    //!
    //! Reported rather than asserted, except for the one bound that would catch
    //! a regression worth catching.
    //!
    //! ## What it found, and what it ruled out
    //!
    //! On 110,500 records one rating costs **~46 ms**, of which the append is
    //! under a microsecond. Everything else is the publish:
    //!
    //! | step                | cost    | share |
    //! | ------------------- | ------- | ----- |
    //! | `librarian_from`    | 27.5 ms | 60%   |
    //! | `log.catalogue()`   | 13.1 ms | 28%   |
    //! | `records().clone()` | 3.9 ms  | 8%    |
    //! | `Changed::of(diff)` | 1.7 ms  | 4%    |
    //! | `rate()`            | ~700 ns | ~0    |
    //!
    //! **It was ~70 ms and the table said `bridge::librarian` was 76% of it** — which was
    //! true, and also measuring a path production no longer takes. That function builds a
    //! scratch copy of every record and folds *that*, to reach the catalogue its caller was
    //! folding anyway; `fold` folds once and hands it over (#256). On the real library the
    //! copy was 83.5 MB, and because it was transient it showed up only in the peak — which
    //! is what a resident set follows: the engine went from **390 MB to 208 MB**.
    //!
    //! **The old number was also the wrong case.** The scratch survives for one thing — a log
    //! that has never asserted holdings needs the scan's map standing in — and this fixture
    //! asserts none, so it had always been timing a *first launch*. Both are reported now, and
    //! the bootstrap is still 58 ms.
    //!
    //! **It ruled out the cheap fix.** §8.5's position-driven `advance()` short
    //! circuits a *caught-up* log to a `Position` comparison, and I expected
    //! wiring the write path through it to be an easy win. It cannot be: after
    //! a write the log is behind by exactly the fact just written, so the
    //! comparison always fails and the fold always runs. `Position::of` is
    //! reported here to make that concrete — it is ~560 µs, so even the check
    //! is not free, and it buys nothing on this path.
    //!
    //! **And it ruled out the clone.** Removing the whole-log clone and its
    //! diff is 7% for a change to how `Changed` is computed, which is the one
    //! thing on this path that decides what every view refreshes. Poor trade.
    //!
    //! What is left is the thing the doc on `Projected::advance` already warns
    //! about: not re-drawing 6,500 rows to change one. That is incremental
    //! narrow application, it is a second implementation of a multi-pass fold,
    //! and the equivalence test is what makes paying for it safe.

    use std::time::Instant;

    use super::*;
    use crate::model::instance::Scanned;

    /// A library of `albums` albums, ten tracks each, over `artists` artists.
    ///
    /// The same shape `seam`'s bench uses, because the two numbers are only
    /// comparable if the library is.
    fn scan_of(artists: usize, albums: usize) -> Vec<Scanned> {
        const GENRES: [&str; 6] = ["Techno", "House", "Folk", "Rock", "Jazz", "Ambient"];
        let mut scan = Vec::new();
        for a in 0..albums {
            for track in 1..=10u16 {
                let artist = format!("Artist {:04}", a % artists);
                scan.push(Scanned {
                    audio: crate::audio_id::AudioId {
                        scheme: 1,
                        hash: (a as u128) * 1000 + u128::from(track),
                    },
                    title: format!("Track {track:02} of {a:04}"),
                    artist: artist.clone(),
                    album: Some(format!("Album {a:04}")),
                    album_artist: Some(artist),
                    genres: vec![GENRES[a % GENRES.len()].to_string()],
                    disc: Some(1),
                    track: Some(track),
                    track_total: Some(10),
                    disc_total: Some(1),
                    length_ms: 200_000,
                    ..Default::default()
                });
            }
        }
        scan
    }

    /// **What a publish says moved comes from what the projection did** — #269.
    ///
    /// The load-bearing half is which way the unlocatable case falls: a refold reported as
    /// `Nothing` leaves every view showing what was true a moment ago, and nothing announces
    /// that. `Wide` costs a re-query. And the narrow case has to name what was touched, or
    /// a rating would be a `Wide` too and #223's narrowness would be gone.
    #[test]
    fn what_moved_is_what_the_projection_applied() {
        use crate::projection::Advanced;
        assert_eq!(super::changed_by(Advanced::AlreadyThere), Changed::Nothing);
        assert_eq!(
            super::changed_by(Advanced::Folded),
            Changed::Wide,
            "a refold was reported as narrower than it is"
        );
        let touched = crate::facts::Touched::Recording(Id::derived(b"a recording"));
        assert_eq!(
            super::changed_by(Advanced::Applied(vec![touched])),
            Changed::These([touched].into_iter().collect()),
            "an applied fact was not reported by what it touched"
        );
    }

    /// **A write does not copy the log either** — #269.
    ///
    /// The neighbour below proved a *read* took no before-picture (#255); `Say` still did,
    /// because it mutates before anything can compare — 83.5 MB per rating on the real
    /// library, freed at once and visible only in the peak. `advance` reports what it applied
    /// now, so the write compares nothing.
    #[test]
    fn a_write_does_not_copy_the_record_set() {
        crate::accounting::alone(
            concat!(module_path!(), "::a_write_does_not_copy_the_record_set"),
            || {
                let device = crate::fixture::device();
                let mut log = Instance::new(device);
                log.ingest(100, &scan_of(200, 650));
                let records = log.records().len();
                assert!(
                    records > 50_000,
                    "only {records} records, so no clone of them would be large enough to see"
                );
                let recording = *log
                    .catalogue()
                    .recordings
                    .keys()
                    .next()
                    .expect("the ingest catalogued one");
                // **On the settled path, and asserted to be.** A log that has never asserted
                // holdings takes the bootstrap — a scratch `Instance` of every record, 83 MB at
                // peak here — which is a first launch and not a write. `bench-write` was measuring
                // that for as long as it existed; this test found it again in its first run.
                log.assert_holdings(150, Default::default());
                assert!(
                    log.catalogue().holdings.contains_key(&device),
                    "the fixture asserts no holdings, so this would measure the bootstrap"
                );

                // **What one copy costs, measured here** rather than estimated, and the bound is
                // half of it: a restored clone fails by a whole copy, not by the kilobyte a bound
                // of exactly one copy left — seen, and too fine for a counter every thread shares.
                let (_, one_copy, _) = crate::accounting::measure(|| log.records().clone());
                assert!(
                    one_copy > 20 * 1024 * 1024,
                    "a copy of {records} records is only {} MB — the instrument is not attached",
                    crate::accounting::mb(one_copy)
                );

                // **Spawned the engine's way**: `derives = false`. A local desk derives its
                // `Librarian` on every publish — 23 MB on this fixture, L2's materialisation and
                // not a copy of the log — and the engine, which is what this is about, does not.
                let projected = crate::projection::Projected::rebuild(log.records());
                let desk = Desk::spawn(
                    log,
                    projected,
                    Holdings::default(),
                    device,
                    100,
                    None,
                    true,
                    false,
                );
                desk.settled();

                let (_, _kept, peak) = crate::accounting::measure(|| {
                    desk.appender()
                        .expect("a desk that appends")
                        .say(move |log| log.rate(200, recording, Some(4)));
                    desk.settled();
                });
                // **The instrument**: the rating landed, narrowly.
                assert_eq!(
                    desk.current().listened.ratings.get(&recording).copied(),
                    Some(4),
                    "the rating did not land, so nothing was measured"
                );
                assert!(
                    matches!(&desk.current().changed, Changed::These(t) if t.len() == 1),
                    "one rating did not publish as one entry: {:?}",
                    desk.current().changed
                );
                assert!(
                    peak < one_copy / 2,
                    "a write allocated {} MB at peak, and one copy of the log is {} MB — it was copied",
                    crate::accounting::mb(peak),
                    crate::accounting::mb(one_copy)
                );
            },
        );
    }

    /// **A read does not copy the log** — #255.    /// **A read does not copy the log** — #255.
    ///
    /// The job loop cloned the record set before *every* job so the two that diff could compute
    /// a narrow `Changed`. That is 83.5 MB on the real library, and #257's programme made reads
    /// frequent — a `queue.get` paid for a rating's before-picture.
    ///
    /// It did not show up as a leak, which is why it took a peak measurement to find: the clone
    /// is freed immediately, `live` stays flat, and only the **peak** moves. A resident set
    /// tracks the peak, so the engine reported 390 MB while holding 118.5.
    ///
    /// Asserted on allocation rather than time, because a clone of 110,500 records takes 3.2ms
    /// — real, but the sort of number that reads as acceptable.
    #[test]
    fn a_read_does_not_copy_the_record_set() {
        crate::accounting::alone(
            concat!(module_path!(), "::a_read_does_not_copy_the_record_set"),
            || {
                let device = crate::fixture::device();
                let mut log = Instance::new(device);
                log.ingest(100, &scan_of(200, 650));
                let records = log.records().len();
                // **The instrument**: a peak bound over an empty log passes for nothing.
                assert!(
                    records > 50_000,
                    "only {records} records, so no clone of them would be large enough to see"
                );

                let desk = Desk::open(log, Holdings::default(), device, 100, None);
                desk.settled();

                // One read, measured.
                let (answered, _kept, peak) = crate::accounting::measure(|| {
                    desk.programme(crate::librarian::programme::Ask::Look {
                        from: None,
                        limit: 1,
                    })
                });
                assert!(
                    answered.is_some(),
                    "the desk did not answer, so nothing was measured"
                );

                // A `Record` is well over 100 bytes once its fact is counted, so a copy of the set is
                // megabytes. A generous bound: anything near the set's size means it was copied.
                let floor = records * 64;
                assert!(
                    peak < floor,
                    "a read allocated {} MB at peak over {records} records — the log was copied",
                    crate::accounting::mb(peak)
                );
            },
        );
    }

    #[test]
    fn one_rating_is_not_a_whole_rebuild() {
        let device = crate::fixture::device();
        let mut log = Instance::new(device);
        log.ingest(100, &scan_of(200, 650));
        let records = log.records().len();
        let held = Arc::new(Holdings::default());

        // The recording to rate: any one the ingest minted.
        let recording = log
            .catalogue()
            .ratings
            .keys()
            .next()
            .copied()
            .unwrap_or_else(|| Id::derived(b"absent"));

        // The projection the thread holds, current before the write — #267.
        let mut projected = crate::projection::Projected::rebuild(log.records());

        // 1. The append itself.
        let t = Instant::now();
        log.rate(200, recording, Some(4));
        let append = t.elapsed();

        // 2. What the job loop *used* to do around it — #269: clone the log before,
        // diff it after. Timed so the table says what was removed, not just what is.
        let t = Instant::now();
        let before = log.records().clone();
        let moved = Changed::of(log.records().difference(&before));
        let _ = moved;
        let before_and_diff = t.elapsed();

        // 4. The publish, in the order `fold` actually does it — #256.
        //
        // **It used to measure `bridge::librarian`, which `fold` no longer calls.** That
        // function builds a scratch copy of every record and folds *that*; `fold` now folds
        // once and hands the catalogue over. A benchmark of a path production abandoned is
        // worse than none: it reported 55.9ms of work that had stopped happening, and the
        // number looked like the thing to optimise.
        let t = Instant::now();
        let catalogue = log.catalogue();
        let catalogued = t.elapsed();

        // **What the thread does instead** — #267: one fact applied to the projection it
        // already holds. Reported beside the fold it replaced, and asserted to be on the
        // path it claims, because a benchmark that measures the refold and reports it as
        // the write is the mistake this test has already made once.
        let t = Instant::now();
        let advanced = projected.advance(log.records());
        let moved = changed_by(advanced.clone());
        let applied = t.elapsed();
        assert_eq!(
            advanced.applied(),
            1,
            "a rating is one narrow fact above the watermark, and the projection did not apply it: {advanced:?}"
        );
        assert_eq!(
            projected.catalogue(),
            &catalogue,
            "the applied projection disagrees with the fold"
        );

        let t = Instant::now();
        let library = crate::bridge::librarian_from(&catalogue, &held, log.records(), device, 200);
        let bootstrap = t.elapsed();
        let _ = library;

        // **And the path a real library takes**, which this fixture was not on.
        //
        // `librarian_from` falls back to the scratch copy when the log has never asserted
        // holdings — a first launch, before `Job::Scan` has written one (#237). This fixture
        // asserts none, so the number above is the *bootstrap*, and this benchmark had been
        // reporting it as the cost of an ordinary write for as long as it has existed.
        let mut asserted = Instance::new(device);
        asserted.merge(200, log.records());
        asserted.assert_holdings(200, Default::default());
        let settled = asserted.catalogue();
        assert!(
            settled.holdings.contains_key(&device),
            "the fixture still asserts no holdings, so both numbers are the bootstrap"
        );
        let t = Instant::now();
        let library =
            crate::bridge::librarian_from(&settled, &held, asserted.records(), device, 200);
        let drawn = t.elapsed();
        let publish = drawn + applied;
        let _ = (library, catalogue);

        // And what the position comparison costs, for the same log — the thing
        // §8.5 says a caught-up advance should cost instead of a fold.
        let t = Instant::now();
        let head = crate::projection::Position::of(log.records());
        let positioned = t.elapsed();
        let _ = head;

        let total = append + publish;
        eprintln!(
            "\n{records} records, one rating appended\n  \
             rate()              {append:>9.1?}\n  \
             publish, of which:  {publish:>9.1?}\n    \
               log.catalogue()   {catalogued:>9.1?}   (the refold the thread no longer does)\n    \
               advance()         {applied:>9.1?}   (what it does instead — #267)\n    \
               librarian_from    {drawn:>9.1?}\n  \
             ---\n  \
             a first launch, where the scan's map is the bootstrap:\n    \
               librarian_from    {bootstrap:>9.1?}\n  \
             ---\n  \
             one write           {total:>9.1?}\n\n  \
             Position::of        {positioned:>9.1?}   (what §8.5 wants a caught-up advance to cost)\n  \
             clone + diff        {before_and_diff:>9.1?}   (the before-picture a write no longer takes — #269)\n"
        );

        assert!(
            matches!(moved, Changed::These(_)),
            "a rating is narrow, so the publish could have named exactly what moved: {moved:?}"
        );

        // **The one bound worth asserting.** What must not come back is the
        // whole-log clone growing into something superlinear, or the fold
        // regaining a per-row scan — both of which show up here as a write
        // costing a second rather than a fraction of one.
        assert!(
            total < std::time::Duration::from_secs(2),
            "one write took {total:?}; something has become quadratic"
        );
    }
}
