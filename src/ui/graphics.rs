//! **Pictures in the terminal, by kitty's graphics protocol** — #426, `ui-direction.md` step 8.
//!
//! An image is sent once, and then **placed by text**: each cell it covers holds a placeholder
//! character, U+10EEEE, whose two combining marks say which row and column of the image it is
//! and whose foreground colour says which image. Because they are text, ratatui draws them like
//! any other cell, and a popup draws over them the same way. kitty and Ghostty both have it.
//!
//! **Copied from vimtracker** (`graphics/protocol.rs`), as its DSP was (Decision Log,
//! 2026-11-30): the placeholder, the marks — kitty's `rowcolumn-diacritics.txt` — the commands
//! and the question asked at start. Two things differ. The image is raw RGBA rather than PNG,
//! so there is no encoder to carry; and base64 is the twenty lines below rather than a
//! dependency, because that is all of it that is needed.

use std::io::{self, Write};

use ratatui::style::Color;

/// The character that stands for a piece of an image.
pub const PLACEHOLDER: char = '\u{10EEEE}';
/// The most cells an image can cover across or down: one for each mark.
pub const MOST_CELLS: usize = 297;
/// The marks that give a placeholder's row and column, all of kitty's
/// `rowcolumn-diacritics.txt`, in its order.
const POSITIONS: [char; MOST_CELLS] = [
    '\u{305}',
    '\u{30D}',
    '\u{30E}',
    '\u{310}',
    '\u{312}',
    '\u{33D}',
    '\u{33E}',
    '\u{33F}',
    '\u{346}',
    '\u{34A}',
    '\u{34B}',
    '\u{34C}',
    '\u{350}',
    '\u{351}',
    '\u{352}',
    '\u{357}',
    '\u{35B}',
    '\u{363}',
    '\u{364}',
    '\u{365}',
    '\u{366}',
    '\u{367}',
    '\u{368}',
    '\u{369}',
    '\u{36A}',
    '\u{36B}',
    '\u{36C}',
    '\u{36D}',
    '\u{36E}',
    '\u{36F}',
    '\u{483}',
    '\u{484}',
    '\u{485}',
    '\u{486}',
    '\u{487}',
    '\u{592}',
    '\u{593}',
    '\u{594}',
    '\u{595}',
    '\u{597}',
    '\u{598}',
    '\u{599}',
    '\u{59C}',
    '\u{59D}',
    '\u{59E}',
    '\u{59F}',
    '\u{5A0}',
    '\u{5A1}',
    '\u{5A8}',
    '\u{5A9}',
    '\u{5AB}',
    '\u{5AC}',
    '\u{5AF}',
    '\u{5C4}',
    '\u{610}',
    '\u{611}',
    '\u{612}',
    '\u{613}',
    '\u{614}',
    '\u{615}',
    '\u{616}',
    '\u{617}',
    '\u{657}',
    '\u{658}',
    '\u{659}',
    '\u{65A}',
    '\u{65B}',
    '\u{65D}',
    '\u{65E}',
    '\u{6D6}',
    '\u{6D7}',
    '\u{6D8}',
    '\u{6D9}',
    '\u{6DA}',
    '\u{6DB}',
    '\u{6DC}',
    '\u{6DF}',
    '\u{6E0}',
    '\u{6E1}',
    '\u{6E2}',
    '\u{6E4}',
    '\u{6E7}',
    '\u{6E8}',
    '\u{6EB}',
    '\u{6EC}',
    '\u{730}',
    '\u{732}',
    '\u{733}',
    '\u{735}',
    '\u{736}',
    '\u{73A}',
    '\u{73D}',
    '\u{73F}',
    '\u{740}',
    '\u{741}',
    '\u{743}',
    '\u{745}',
    '\u{747}',
    '\u{749}',
    '\u{74A}',
    '\u{7EB}',
    '\u{7EC}',
    '\u{7ED}',
    '\u{7EE}',
    '\u{7EF}',
    '\u{7F0}',
    '\u{7F1}',
    '\u{7F3}',
    '\u{816}',
    '\u{817}',
    '\u{818}',
    '\u{819}',
    '\u{81B}',
    '\u{81C}',
    '\u{81D}',
    '\u{81E}',
    '\u{81F}',
    '\u{820}',
    '\u{821}',
    '\u{822}',
    '\u{823}',
    '\u{825}',
    '\u{826}',
    '\u{827}',
    '\u{829}',
    '\u{82A}',
    '\u{82B}',
    '\u{82C}',
    '\u{82D}',
    '\u{951}',
    '\u{953}',
    '\u{954}',
    '\u{F82}',
    '\u{F83}',
    '\u{F86}',
    '\u{F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

/// The most base64 the protocol takes in one command.
const CHUNK: usize = 4096;

/// **A line of placeholders** for row `row` of an image `columns` cells wide.
pub fn placeholder_row(row: usize, columns: usize) -> String {
    placeholder_cells(row, 0..columns)
}

/// **Placeholders for columns `columns` of row `row`**, so another image can take a cell in the
/// middle of a row — the playhead's, over a deck's waveform.
///
/// **Only the first cell says where it is** (#567): a placeholder with no diacritics is the
/// cell to its left's row and the next column, when it is the same image. Kitty works that out
/// as it draws, not as the cell is written — measured: a run's first cell rewritten from column
/// 0 to 5, and the nineteen bare cells after it, never rewritten, showed 6 to 19. So a run that
/// scrolls changes only its first cell, and the rest are the same text frame after frame, which
/// the frame's diff then never sends. Every cell spelled out, a scrolling panel rewrote all of
/// them at every step.
pub fn placeholder_cells(row: usize, columns: std::ops::Range<usize>) -> String {
    let columns = columns.start.min(MOST_CELLS)..columns.end.min(MOST_CELLS);
    let mut out = String::with_capacity(columns.len() * 4 + 4);
    for column in columns.clone() {
        out.push(PLACEHOLDER);
        if column == columns.start {
            out.push(POSITIONS[row.min(MOST_CELLS - 1)]);
            out.push(POSITIONS[column]);
        }
    }
    out
}

/// The foreground that says which image a placeholder belongs to: the id, as a colour.
pub fn id_color(id: u32) -> Color {
    Color::Rgb((id >> 16) as u8, (id >> 8) as u8, id as u8)
}

/// Standard base64, padded — what the protocol's payload is written in.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Write one command.
fn command(out: &mut impl Write, controls: &str, data: &[u8]) -> io::Result<()> {
    out.write_all(b"\x1b_G")?;
    out.write_all(controls.as_bytes())?;
    out.write_all(b";")?;
    out.write_all(data)?;
    out.write_all(b"\x1b\\")
}

/// An RGBA image to send, and how many cells it covers.
pub struct Image<'a> {
    pub id: u32,
    pub width: usize,
    pub height: usize,
    pub rgba: &'a [u8],
    pub columns: usize,
    pub rows: usize,
}

/// **How hard an image is compressed** — #554: zlib's fastest level. A waveform's cell is long
/// runs of one colour or none, so the fastest level already takes it down fifty-fold or more,
/// and costs less than base64-encoding the raw pixels did.
const LEVEL: u8 = 1;

/// **Send an image for placeholders to place**, in pieces, replacing any under its id. `U=1`
/// makes the placement a virtual one, which is what placeholders show; `q=2` keeps the
/// terminal from answering, as its answers would arrive as key presses. **`o=z`: the pixels go
/// zlib-compressed** (#554), which kitty and Ghostty inflate; the deck editor's moving line was
/// 1.3 MB/s raw.
pub fn transmit(out: &mut impl Write, image: &Image) -> io::Result<()> {
    let encoded = base64(&miniz_oxide::deflate::compress_to_vec_zlib(
        image.rgba, LEVEL,
    ));
    let mut chunks = encoded.as_bytes().chunks(CHUNK).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        let controls = if first {
            let Image {
                id,
                width,
                height,
                columns,
                rows,
                ..
            } = image;
            format!(
                "a=T,U=1,f=32,o=z,s={width},v={height},i={id},c={columns},r={rows},q=2,m={more}"
            )
        } else {
            format!("q=2,m={more}")
        };
        command(out, &controls, chunk)?;
        first = false;
    }
    Ok(())
}

/// The id the question about images asks with, which no image of ours has.
const QUERY_ID: u32 = 31;

/// What the terminal said to the question, once it has said all of it. The question is followed
/// by one for the terminal's attributes, which every terminal answers, in order — so an answer
/// that ends without an OK first is a no.
fn answer(reply: &[u8]) -> Option<bool> {
    let text = String::from_utf8_lossy(reply);
    let attributes = text.find("\x1b[?")?;
    text[attributes..]
        .contains('c')
        .then(|| text[..attributes].contains(&format!("\x1b_Gi={QUERY_ID};OK\x1b\\")))
}

/// **Whether this terminal draws images**, asked before anything else reads the keyboard: send
/// one pixel to be checked and not shown, ask for the terminal's attributes after it, and read
/// both answers. A terminal that never answers is a no after two seconds.
pub fn supported() -> io::Result<bool> {
    use std::fs::OpenOptions;
    use std::io::Read;
    let mut tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let mut reader = tty.try_clone()?;
    ratatui::crossterm::terminal::enable_raw_mode()?;
    let pixel = base64(&[255, 255, 255, 255]);
    let asked = command(
        &mut tty,
        &format!("a=q,i={QUERY_ID},f=32,s=1,v=1"),
        pixel.as_bytes(),
    )
    .and_then(|()| tty.write_all(b"\x1b[c"))
    .and_then(|()| tty.flush());
    let (send, receive) = std::sync::mpsc::channel();
    // On its own thread, so a terminal that never answers cannot hold the program up.
    std::thread::spawn(move || {
        let mut reply = Vec::new();
        let mut buffer = [0; 256];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => reply.extend(&buffer[..read]),
            }
            if let Some(answer) = answer(&reply) {
                let _ = send.send(answer);
                return;
            }
        }
    });
    let supported = receive
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap_or(false);
    ratatui::crossterm::terminal::disable_raw_mode()?;
    asked.map(|()| supported)
}

/// **What the view wants on screen, and what the terminal already has.** A draw says which
/// images it placed and from what; between frames the loop sends only those that changed.
#[derive(Debug, Default)]
pub struct Pictures {
    /// Asked for this frame: an id, the key that says what it shows, and its pixels.
    wanted: Vec<(u32, u64, Picture)>,
    /// What each id was last sent as.
    sent: std::collections::HashMap<u32, u64>,
    /// **Direct placements asked for this frame** (#529), and the image ids last placed so.
    placed: Vec<Placement>,
    shown: Vec<u32>,
}

/// **An image shown at its own size from a cell, cropped** — #529: a direct placement, not a
/// placeholder's virtual one. A placeholder moves a whole cell at a time, and kitty ignores a
/// virtual placement's crop (measured); a direct placement's crop and its offset within its first
/// cell move it a pixel at a time, by a command of a few dozen bytes and no pixels — which is
/// what a waveform scrolling under a playhead needs to move smoothly. Below the text (`z=-1`),
/// so the cells it covers are written blank, and redone every frame it is asked for: a frame
/// that does not ask takes it away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// An image already sent, by [`Pictures::want`].
    pub id: u32,
    /// The screen cell it starts in, from 0, and how far into that cell in pixels.
    pub column: u16,
    pub row: u16,
    pub offset: u16,
    /// The part of the image shown: from pixel `crop_x`, `crop_w` across and `crop_h` down.
    pub crop_x: u32,
    pub crop_w: u32,
    pub crop_h: u32,
}

/// An image's pixels and the cells it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub columns: usize,
    pub rows: usize,
}

impl Pictures {
    /// **Ask for `id` to show what `key` names**, built by `make` only if the terminal does not
    /// already have it — a waveform is the same frame after frame.
    pub fn want(&mut self, id: u32, key: u64, make: impl FnOnce() -> Picture) {
        if self.sent.get(&id) != Some(&key) && !self.wanted.iter().any(|(i, _, _)| *i == id) {
            self.wanted.push((id, key, make()));
        }
    }

    /// **Send what changed** — after a draw, before the next.
    pub fn send(&mut self, out: &mut impl Write) -> io::Result<()> {
        for (id, key, p) in self.wanted.drain(..) {
            transmit(
                out,
                &Image {
                    id,
                    width: p.width,
                    height: p.height,
                    rgba: &p.rgba,
                    columns: p.columns,
                    rows: p.rows,
                },
            )?;
            self.sent.insert(id, key);
        }
        out.flush()
    }

    /// Whether anything waits to be sent.
    pub fn pending(&self) -> bool {
        !self.wanted.is_empty()
    }

    /// **Show an image at its own size here this frame** (#529), cropped.
    pub fn place(&mut self, placement: Placement) {
        self.placed.push(placement);
    }

    /// **Write this frame's direct placements, and take away last frame's not asked for again**
    /// — after the images are sent, so a placement never names one the terminal has not got.
    /// The cursor is put back where it was, and each placement leaves it alone (`C=1`).
    pub fn place_frame(&mut self, out: &mut impl Write) -> io::Result<()> {
        let placed = std::mem::take(&mut self.placed);
        for gone in self
            .shown
            .iter()
            .filter(|id| !placed.iter().any(|p| p.id == **id))
        {
            write!(out, "\x1b_Ga=d,d=i,i={gone},p=1,q=2\x1b\\")?;
        }
        for p in &placed {
            write!(
                out,
                "\x1b7\x1b[{};{}H\x1b_Ga=p,i={},p=1,x={},y=0,w={},h={},X={},C=1,z=-1,q=2\x1b\\\x1b8",
                p.row + 1,
                p.column + 1,
                p.id,
                p.crop_x,
                p.crop_w,
                p.crop_h,
                p.offset,
            )?;
        }
        self.shown = placed.iter().map(|p| p.id).collect();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A direct placement is written while asked for and taken away when not** — #529. The
    /// first frame asks for one: it is placed at its cell, cropped, below the text, the cursor
    /// put back. The next asks for nothing: it is deleted, by its id and placement, keeping the
    /// image. A third asks for nothing again: nothing is written, since nothing is shown.
    #[test]
    fn a_direct_placement_is_written_while_asked_and_taken_away_when_not() {
        let mut pictures = Pictures::default();
        pictures.place(Placement {
            id: 0x4300,
            column: 4,
            row: 9,
            offset: 7,
            crop_x: 123,
            crop_w: 800,
            crop_h: 600,
        });
        let frame = |pictures: &mut Pictures| {
            let mut out = Vec::new();
            pictures.place_frame(&mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let first = frame(&mut pictures);
        assert_eq!(
            first,
            "\x1b7\x1b[10;5H\x1b_Ga=p,i=17152,p=1,x=123,y=0,w=800,h=600,X=7,C=1,z=-1,q=2\x1b\\\x1b8"
        );
        assert_eq!(frame(&mut pictures), "\x1b_Ga=d,d=i,i=17152,p=1,q=2\x1b\\");
        assert_eq!(frame(&mut pictures), "", "deleted twice");
    }

    #[test]
    fn base64_is_the_standard_one() {
        // RFC 4648 §10's vectors.
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded, "{plain:?}");
        }
        assert_eq!(base64(&[0xff, 0xfe]), "//4=");
    }

    #[test]
    fn a_large_image_goes_in_pieces_and_only_the_first_says_what_it_is() {
        // Pixels that do not compress, so the image still needs more than one piece.
        let mut seed = 0x2545_f491_u32;
        let rgba: Vec<u8> = (0..3 * CHUNK)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let mut out = Vec::new();
        transmit(
            &mut out,
            &Image {
                id: 1001,
                width: 64,
                height: 48,
                rgba: &rgba,
                columns: 8,
                rows: 3,
            },
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        let commands: Vec<&str> = text.split("\x1b_G").filter(|c| !c.is_empty()).collect();
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&rgba, LEVEL);
        assert_eq!(commands.len(), base64(&packed).len().div_ceil(CHUNK));
        assert!(
            commands.len() > 1,
            "one piece: the test says nothing about pieces"
        );
        assert!(commands[0].starts_with("a=T,U=1,f=32,o=z,s=64,v=48,i=1001,c=8,r=3,q=2,m=1;"));
        assert!(commands[1].starts_with("q=2,m=1;"));
        assert!(commands.last().unwrap().starts_with("q=2,m=0;"));
        assert!(commands.iter().all(|c| c.ends_with("\x1b\\")));
        // **The pieces put together inflate to the pixels** (#554): what the terminal is
        // given is what was drawn.
        let payload: String = commands
            .iter()
            .map(|c| &c[c.find(';').unwrap() + 1..c.len() - 2])
            .collect();
        let inflated = miniz_oxide::inflate::decompress_to_vec_zlib(&unbase64(&payload)).unwrap();
        assert_eq!(inflated, rgba);
    }

    /// Standard base64 back to bytes, for reading what [`transmit`] wrote.
    fn unbase64(text: &str) -> Vec<u8> {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let value = |c: u8| ALPHABET.iter().position(|a| *a == c).unwrap() as u32;
        let mut out = Vec::new();
        for quad in text.as_bytes().chunks(4) {
            let n = quad.iter().enumerate().fold(0u32, |n, (i, c)| {
                n | if *c == b'=' {
                    0
                } else {
                    value(*c) << (18 - 6 * i)
                }
            });
            let pad = quad.iter().filter(|c| **c == b'=').count();
            out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
        }
        out
    }

    /// **A waveform's cell goes over the wire many times smaller** — #554. A cell the deck editor
    /// sends as its line moves: 17 by 495 pixels, a band of the waveform's colour across the
    /// middle, the line down it. Raw it was 33,660 bytes; it must go in under a twentieth.
    #[test]
    fn a_waveforms_cell_goes_many_times_smaller() {
        let (w, h) = (17usize, 495usize);
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            let reach = 200 + (y * 7919 % 40);
            for x in 0..w {
                let px = if x == 8 {
                    [0xc6, 0xd0, 0xf5, 255]
                } else if (y as isize - h as isize / 2).unsigned_abs() <= reach {
                    [0x8c, 0xaa, 0xee, 255]
                } else {
                    continue;
                };
                rgba[(y * w + x) * 4..][..4].copy_from_slice(&px);
            }
        }
        let mut out = Vec::new();
        transmit(
            &mut out,
            &Image {
                id: 7,
                width: w,
                height: h,
                rgba: &rgba,
                columns: 1,
                rows: 15,
            },
        )
        .unwrap();
        assert!(
            out.len() * 20 < rgba.len(),
            "{} bytes on the wire for {} of pixels",
            out.len(),
            rgba.len()
        );
    }

    /// **A run's first cell says its row and column, and the rest are bare** (#567), which
    /// the terminal reads as the next column along: a run from column 4 is its head and then
    /// placeholders alone.
    #[test]
    fn a_placeholder_says_its_row_and_column() {
        let row: Vec<char> = placeholder_row(1, 2).chars().collect();
        assert_eq!(row, [PLACEHOLDER, POSITIONS[1], POSITIONS[0], PLACEHOLDER]);
        let run: Vec<char> = placeholder_cells(2, 4..7).chars().collect();
        assert_eq!(
            run,
            [
                PLACEHOLDER,
                POSITIONS[2],
                POSITIONS[4],
                PLACEHOLDER,
                PLACEHOLDER
            ]
        );
        assert_eq!(id_color(0x01_02_03), Color::Rgb(1, 2, 3));
    }

    #[test]
    fn the_terminal_says_yes_only_with_an_ok_before_its_attributes() {
        assert_eq!(answer(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;c"), Some(true));
        assert_eq!(answer(b"\x1b[?62;c"), Some(false));
        assert_eq!(answer(b"\x1b_Gi=31;OK\x1b\\"), None, "not finished yet");
    }

    #[test]
    fn a_picture_is_sent_once_until_what_it_shows_changes() {
        let mut pictures = Pictures::default();
        let make = || Picture {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4],
            columns: 1,
            rows: 1,
        };
        pictures.want(5, 100, make);
        let mut out = Vec::new();
        pictures.send(&mut out).unwrap();
        assert!(!out.is_empty());
        pictures.want(5, 100, || panic!("built again though nothing changed"));
        assert!(!pictures.pending());
        pictures.want(5, 101, make);
        assert!(pictures.pending(), "a change was not sent");
    }
}
