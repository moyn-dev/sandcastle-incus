//! The log lines a test's own thread wrote, as `name=value` pairs after the message. For a test
//! that is alone in its binary: tracing decides once, on the thread that reaches a log statement
//! first, whether anyone listens to it, so another test's thread can silence it for this one.
#![allow(dead_code)]

use std::fmt::{self, Write};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Metadata, Subscriber};

#[derive(Clone, Default)]
pub struct Lines(Arc<Mutex<Vec<String>>>);

impl Lines {
    /// The lines that hold `part`.
    pub fn holding(&self, part: &str) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains(part))
            .cloned()
            .collect()
    }

    pub fn all(&self) -> String {
        self.0.lock().unwrap().join("\n")
    }
}

struct Capture(Lines);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut text = Text(String::new());
        event.record(&mut text);
        self.0.0.lock().unwrap().push(text.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Captures what this thread logs until the guard is dropped.
pub fn capture() -> (Lines, DefaultGuard) {
    let lines = Lines::default();

    (lines.clone(), tracing::subscriber::set_default(Capture(lines)))
}
