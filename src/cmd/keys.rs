//! Key names, and the round trip between them and terminal key events.
//!
//! The rc file stores bindings as text, so `parse(format(k)) == k` has to hold
//! for every key we can bind — otherwise saving a config quietly changes it.
//! That property is what the tests here assert.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A bindable key: a code plus the modifiers that matter.
///
/// Deliberately *not* `crossterm::KeyEvent`: that also carries a press/release
/// kind and a state bitfield, and two events that a user would call "the same
/// key" can differ in those. Normalising into this type is what makes the
/// binding map lookups reliable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    /// **Cmd on a Mac, Super elsewhere** — #460, written `D-` as vimtracker writes it. Only
    /// reported by a terminal speaking the kitty keyboard protocol.
    pub cmd: bool,
}

impl Key {
    /// Used by tests and by callers building a binding directly; the default
    /// table goes through the parser instead.
    #[allow(dead_code)]
    pub fn new(code: KeyCode) -> Self {
        Self {
            code,
            ctrl: false,
            alt: false,
            cmd: false,
        }
    }

    /// The same, with control held. Used by the parser's round-trip tests and by the
    /// table that enumerates every `C-<letter>` binding; the default keymap goes
    /// through [`parse`] instead, so nothing in production calls it directly.
    #[allow(dead_code)]
    pub fn ctrl(code: KeyCode) -> Self {
        Self {
            code,
            ctrl: true,
            alt: false,
            cmd: false,
        }
    }

    /// Normalise a terminal event into a bindable key.
    ///
    /// Shift is folded into the character and away: the terminal reports `J` with
    /// SHIFT set, and treating that as different from a bound `J` would mean
    /// no capital binding ever fired.
    ///
    /// **And where the terminal sends the plain key with Shift**, `=` rather than `+`, a
    /// US layout says what Shift makes of it (#477). Under the kitty protocol's
    /// disambiguation kitty does that, so `+` and `_` arrived as `=` and `-` and stepped
    /// small; vimtracker found the same and reads it the same way. The terminal is asked
    /// for the shifted character too, which crossterm puts in place of the plain one, so
    /// this is the fallback.
    pub fn from_event(event: KeyEvent) -> Self {
        let code = match event.code {
            KeyCode::Char(c) if event.modifiers.contains(KeyModifiers::SHIFT) => {
                KeyCode::Char(shift_of(c).unwrap_or(c))
            }
            code => code,
        };
        Self {
            code,
            ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
            alt: event.modifiers.contains(KeyModifiers::ALT),
            cmd: event.modifiers.contains(KeyModifiers::SUPER),
        }
    }
}

/// **What Shift makes of a key on a US layout** — #477, vimtracker's table.
const SHIFTED: [(char, char); 21] = [
    ('`', '~'),
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    ('\\', '|'),
    (';', ':'),
    ('\'', '"'),
    (',', '<'),
    ('.', '>'),
    ('/', '?'),
];

/// The shifted form of a plain character; `None` for one already shifted, as `G` or `:`.
fn shift_of(c: char) -> Option<char> {
    if c.is_ascii_lowercase() {
        return Some(c.to_ascii_uppercase());
    }
    SHIFTED
        .iter()
        .find(|(plain, _)| *plain == c)
        .map(|(_, shifted)| *shifted)
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // So an unresolved binding round-trips through text as it was written.
        if *self == LEADER {
            return f.write_str("<leader>");
        }
        if self.cmd {
            write!(f, "D-")?;
        }
        if self.alt {
            write!(f, "M-")?;
        }
        if self.ctrl {
            write!(f, "^")?;
        }
        f.write_str(&code_name(self.code))
    }
}

fn code_name(code: KeyCode) -> String {
    match code {
        KeyCode::Char(' ') => "space".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "backtab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Insert => "insert".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Esc => "escape".into(),
        KeyCode::F(n) => format!("f{n}"),
        other => format!("{other:?}").to_lowercase(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a key name: {0:?}")]
pub struct KeyParseError(pub String);

/// A bound key sequence: one key, or a chord like `g g`.
///
/// Written space-separated, as in eilmeldung's `"g g"`. A separator character
/// was not an option — `-` and `+` are themselves bindable keys.
pub type Seq = Vec<Key>;

/// The placeholder `<leader>` parses to.
///
/// Parsing stays pure — it cannot know what the leader is — so the sentinel
/// travels in the sequence and is substituted where the configuration lives,
/// when a binding is inserted. `KeyCode::Null` is never produced by a real
/// keypress, so it cannot collide with one.
pub const LEADER: Key = Key {
    code: KeyCode::Null,
    ctrl: false,
    alt: false,
    cmd: false,
};

/// Substitute the configured leader for any placeholder in `seq`.
pub fn resolve_leader(seq: &[Key], leader: Key) -> Seq {
    seq.iter()
        .map(|k| if *k == LEADER { leader } else { *k })
        .collect()
}

/// Parse a whitespace-separated key sequence.
pub fn parse_seq(s: &str) -> Result<Seq, KeyParseError> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.is_empty() {
        return Err(KeyParseError(s.to_string()));
    }
    parts
        .iter()
        .map(|p| {
            if p.eq_ignore_ascii_case("<leader>") {
                Ok(LEADER)
            } else {
                parse(p)
            }
        })
        .collect()
}

/// Render a sequence back to text.
pub fn format_seq(seq: &[Key]) -> String {
    seq.iter()
        .map(|k| k.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Every named key, for completion. Single characters are not listed: there
/// are too many and they are their own names.
pub const NAMES: &[&str] = &[
    "space",
    "enter",
    "tab",
    "backtab",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "escape",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// Parse a key name. Accepts `j`, `space`, `f5`, `^f`, `M-x`, `M-^f`, and `D-l` for Cmd (#460).
pub fn parse(s: &str) -> Result<Key, KeyParseError> {
    let original = s;
    let mut s = s.trim();
    if s.is_empty() {
        return Err(KeyParseError(original.to_string()));
    }

    let mut alt = false;
    let mut ctrl = false;
    let mut cmd = false;

    // Modifiers are prefixes and may be combined, alt outermost.
    loop {
        if let Some(rest) = s.strip_prefix("D-") {
            cmd = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix("M-") {
            alt = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix('^') {
            ctrl = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix("C-") {
            ctrl = true;
            s = rest;
        } else {
            break;
        }
    }

    let code = parse_code(s).ok_or_else(|| KeyParseError(original.to_string()))?;
    Ok(Key {
        code,
        ctrl,
        alt,
        cmd,
    })
}

fn parse_code(s: &str) -> Option<KeyCode> {
    // A single character is itself — including an uppercase one, which is how
    // a shifted binding is written.
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && !c.is_whitespace()
    {
        return Some(KeyCode::Char(c));
    }

    let lower = s.to_ascii_lowercase();
    Some(match lower.as_str() {
        "space" => KeyCode::Char(' '),
        "enter" | "return" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "backspace" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "insert" | "ins" => KeyCode::Insert,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "pgup" => KeyCode::PageUp,
        "pagedown" | "pgdn" | "pgdown" => KeyCode::PageDown,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "escape" | "esc" => KeyCode::Esc,
        other => {
            let n: u8 = other.strip_prefix('f')?.parse().ok()?;
            if (1..=12).contains(&n) {
                KeyCode::F(n)
            } else {
                return None;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Cmd held is a key of its own** — #460: the terminal's event with Super set reads as
    /// `D-l`, which is what a binding writes, and not as plain `l`.
    #[test]
    fn cmd_held_is_a_key_of_its_own() {
        use ratatui::crossterm::event::{KeyEvent, KeyModifiers};
        let held = Key::from_event(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::SUPER));
        assert_eq!(held, parse("D-l").unwrap());
        assert_ne!(held, parse("l").unwrap(), "Cmd-l read as l");
    }

    #[test]
    fn plain_characters() {
        assert_eq!(parse("j").unwrap(), Key::new(KeyCode::Char('j')));
        // Uppercase is its own key, not j-plus-shift.
        assert_eq!(parse("J").unwrap(), Key::new(KeyCode::Char('J')));
        assert_eq!(parse("/").unwrap(), Key::new(KeyCode::Char('/')));
        assert_eq!(parse("1").unwrap(), Key::new(KeyCode::Char('1')));
    }

    #[test]
    fn named_keys_and_aliases() {
        assert_eq!(parse("space").unwrap(), Key::new(KeyCode::Char(' ')));
        assert_eq!(parse("enter").unwrap(), Key::new(KeyCode::Enter));
        assert_eq!(parse("return").unwrap(), Key::new(KeyCode::Enter));
        assert_eq!(parse("pgup").unwrap(), Key::new(KeyCode::PageUp));
        assert_eq!(parse("PageUp").unwrap(), Key::new(KeyCode::PageUp));
        assert_eq!(parse("f5").unwrap(), Key::new(KeyCode::F(5)));
    }

    #[test]
    fn modifiers() {
        assert_eq!(parse("^f").unwrap(), Key::ctrl(KeyCode::Char('f')));
        assert_eq!(parse("C-f").unwrap(), Key::ctrl(KeyCode::Char('f')));
        let alt_x = parse("M-x").unwrap();
        assert!(alt_x.alt && !alt_x.ctrl);
        let both = parse("M-^f").unwrap();
        assert!(both.alt && both.ctrl);
    }

    #[test]
    fn sequences_round_trip() {
        for text in ["j", "g g", "g t", "^f", "M-x", "g space", "g f5"] {
            let seq = parse_seq(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            assert_eq!(format_seq(&seq), text, "{text:?} did not round trip");
        }
    }

    #[test]
    fn a_sequence_of_one_is_just_a_key() {
        assert_eq!(parse_seq("j").unwrap(), vec![Key::new(KeyCode::Char('j'))]);
    }

    #[test]
    fn extra_whitespace_is_forgiven() {
        assert_eq!(parse_seq("  g   g  ").unwrap().len(), 2);
    }

    #[test]
    fn every_named_key_parses() {
        for name in NAMES {
            parse(name).unwrap_or_else(|e| panic!("{name:?} does not parse: {e}"));
        }
    }

    #[test]
    fn rejects_nonsense() {
        assert!(parse("").is_err());
        assert!(parse("   ").is_err());
        assert!(parse("notakey").is_err());
        assert!(parse("f13").is_err());
        assert!(parse_seq("").is_err());
        assert!(parse_seq("g notakey").is_err());
    }

    /// The property the rc file depends on: a saved binding must parse back to
    /// the key it came from, or writing a config silently rewrites it.
    #[test]
    fn every_bindable_key_round_trips() {
        let mut keys: Vec<Key> = Vec::new();
        for c in "abzAZ019/?:<>-+=[]".chars() {
            keys.push(Key::new(KeyCode::Char(c)));
            keys.push(Key::ctrl(KeyCode::Char(c)));
        }
        keys.push(Key::new(KeyCode::Char(' ')));
        for code in [
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Insert,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Esc,
        ] {
            keys.push(Key::new(code));
            keys.push(Key::ctrl(code));
        }
        for n in 1..=12 {
            keys.push(Key::new(KeyCode::F(n)));
        }
        keys.push(Key {
            code: KeyCode::Char('x'),
            ctrl: true,
            alt: true,
            cmd: false,
        });
        keys.push(Key {
            code: KeyCode::Char('l'),
            ctrl: false,
            alt: false,
            cmd: true,
        });

        for key in keys {
            let text = key.to_string();
            let back = parse(&text)
                .unwrap_or_else(|e| panic!("{key:?} formatted as {text:?} and failed: {e}"));
            assert_eq!(back, key, "{text:?} did not round trip");
        }
    }

    #[test]
    fn shift_is_folded_into_the_character() {
        let event = KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT);
        // Otherwise a bound `J` would never fire, because the terminal always
        // sets SHIFT alongside the capital.
        assert_eq!(Key::from_event(event), Key::new(KeyCode::Char('J')));
    }

    /// **A plain key with Shift is the key Shift makes** — #477: kitty sends Shift-`=` as `=`
    /// with SHIFT, and that is `+`, the large step, not `=`, the small one. The bound keys
    /// it must reach are checked first to be the shifted ones, so a binding table that
    /// moved would not leave this passing on keys nothing uses.
    #[test]
    fn a_plain_key_with_shift_is_the_key_shift_makes() {
        assert!(
            crate::cmd::bind::CMD_ADJUSTS.iter().any(|(c, _)| *c == '+')
                && crate::cmd::bind::CMD_ADJUSTS.iter().any(|(c, _)| *c == '_'),
            "+ and _ are not the large steps any more"
        );
        for (plain, shifted) in [('=', '+'), ('-', '_'), (';', ':'), ('g', 'G')] {
            let event = KeyEvent::new(KeyCode::Char(plain), KeyModifiers::SHIFT);
            assert_eq!(
                Key::from_event(event),
                Key::new(KeyCode::Char(shifted)),
                "Shift-{plain}"
            );
        }
        let plain = KeyEvent::new(KeyCode::Char('='), KeyModifiers::NONE);
        assert_eq!(
            Key::from_event(plain),
            Key::new(KeyCode::Char('=')),
            "= alone"
        );
    }
}
