//! **A MIDI controller: its messages, and a port to it** — `docs/design/midi.md`.
//!
//! [`twister`] is what the Midi Fighter Twister sends and how it is told what to show, as
//! pure functions over bytes. [`Port`] is the connection: found by name, opened both ways,
//! and found again when the device comes back.

pub mod twister;

use crossbeam_channel::{Receiver, Sender, unbounded};

#[derive(Debug, thiserror::Error)]
pub enum MidiError {
    #[error("MIDI is not available: {0}")]
    Unavailable(String),
    #[error("no MIDI device named {0:?} is connected")]
    Absent(String),
    #[error("could not open {name:?}: {why}")]
    Open { name: String, why: String },
    #[error("could not send to {name:?}: {why}")]
    Send { name: String, why: String },
}

/// **A device found by name, open both ways.**
///
/// What it sends arrives on [`Port::messages`], as the raw bytes of each message, from
/// midir's own input thread. Dropping the port closes both directions.
pub struct Port {
    name: String,
    _input: midir::MidiInputConnection<()>,
    output: midir::MidiOutputConnection,
    messages: Receiver<Vec<u8>>,
}

impl Port {
    /// Open the first device whose name contains `name`, both ways.
    pub fn open(name: &str) -> Result<Self, MidiError> {
        let mut input =
            midir::MidiInput::new("gmuse").map_err(|e| MidiError::Unavailable(e.to_string()))?;
        // **SysEx in, too.** midir drops it by default, and a device's identity reply — which
        // firmware it runs, and so whether it has native mode — is SysEx.
        input.ignore(midir::Ignore::None);
        let output =
            midir::MidiOutput::new("gmuse").map_err(|e| MidiError::Unavailable(e.to_string()))?;
        let found_in = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|n| n.contains(name)))
            .ok_or_else(|| MidiError::Absent(name.to_string()))?;
        let found_out = output
            .ports()
            .into_iter()
            .find(|p| output.port_name(p).is_ok_and(|n| n.contains(name)))
            .ok_or_else(|| MidiError::Absent(name.to_string()))?;

        let (tx, messages): (Sender<Vec<u8>>, _) = unbounded();
        let open = |why: String| MidiError::Open {
            name: name.to_string(),
            why,
        };
        let input = input
            .connect(
                &found_in,
                "gmuse-in",
                move |_stamp, bytes, ()| {
                    let _ = tx.send(bytes.to_vec());
                },
                (),
            )
            .map_err(|e| open(e.to_string()))?;
        let output = output
            .connect(&found_out, "gmuse-out")
            .map_err(|e| open(e.to_string()))?;
        Ok(Self {
            name: name.to_string(),
            _input: input,
            output,
            messages,
        })
    }

    /// Whether a device with this name is connected now. One listing, no connection.
    pub fn present(name: &str) -> bool {
        midir::MidiInput::new("gmuse-probe").is_ok_and(|input| {
            input
                .ports()
                .iter()
                .any(|p| input.port_name(p).is_ok_and(|n| n.contains(name)))
        })
    }

    /// What the device has sent, in order.
    pub fn messages(&self) -> &Receiver<Vec<u8>> {
        &self.messages
    }

    /// Send one message.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), MidiError> {
        self.output.send(bytes).map_err(|e| MidiError::Send {
            name: self.name.clone(),
            why: e.to_string(),
        })
    }
}
