//! Facts one request learns while it runs, for the "Answered MCP request" log line.
//!
//! Only keys the log contract names are written, and only digests, counts, keys of objects and field
//! names: never values, handles, state, tokens or URIs.

use parking_lot::Mutex;

/// Key/value pairs for the answer line of one request, in the order they were set.
#[derive(Debug, Default)]
pub struct RequestNotes(Mutex<Vec<(&'static str, String)>>);

impl RequestNotes {
    pub fn set(&self, key: &'static str, value: impl Into<String>) {
        let mut notes = self.0.lock();
        let value = value.into();
        if let Some(slot) = notes.iter_mut().find(|(existing, _)| *existing == key) {
            slot.1 = value;
        } else {
            notes.push((key, value));
        }
    }

    /// The value of `key`, when set.
    pub fn get(&self, key: &str) -> Option<String> {
        self.0
            .lock()
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, value)| value.clone())
    }

    /// Every note as `key=value`, space separated.
    pub fn render(&self) -> String {
        self.0
            .lock()
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}
