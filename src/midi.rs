//! Native MIDI-Eingänge.

use crate::state::Cmd;
use midir::{Ignore, MidiInput, MidiInputConnection};
use std::sync::mpsc::Sender;

fn input() -> Result<MidiInput, String> {
    let mut input = MidiInput::new("VJ Studio").map_err(|e| format!("MIDI nicht verfügbar: {e}"))?;
    input.ignore(Ignore::All);
    Ok(input)
}

pub fn list_inputs() -> Vec<String> {
    let Ok(input) = input() else { return vec![] };
    input.ports().iter().filter_map(|p| input.port_name(p).ok()).collect()
}

/// Öffnet einen Eingang oder (bei leerem Namen) alle.
pub fn open(selected: &str, tx: &Sender<Cmd>) -> Result<Vec<MidiInputConnection<()>>, String> {
    let mut open = Vec::new();
    let mut errors = Vec::new();
    for name in list_inputs().into_iter().filter(|n| selected.is_empty() || n == selected) {
        let input = input()?;
        let Some(port) = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| n == name)) else {
            continue;
        };
        let (tx, port_name) = (tx.clone(), name.clone());
        let on_message = move |_: u64, m: &[u8], _: &mut ()| {
            if let [status, number, value] = *m {
                let _ = tx.send(Cmd::MidiData { port: port_name.clone(), data: [status, number, value] });
            }
        };
        match input.connect(&port, "VJ Studio Eingang", on_message, ()) {
            Ok(c) => open.push(c),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    match (open.is_empty(), errors.is_empty()) {
        (false, _) => Ok(open),
        (true, true) => Err("Kein MIDI-Eingang gefunden. Controller anschließen und erneut versuchen.".into()),
        (true, false) => Err(errors.join("; ")),
    }
}
