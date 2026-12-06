use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
    Success,
}

/// Everything a long-running job reports back to the UI/CLI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Log(Level, String),
    /// A new named stage started ("SetupConnection", "Get PIT", "boot.img" …).
    Stage(String),
    /// Overall byte progress.
    Progress { done: u64, total: u64 },
    /// The backend learned a better device name (e.g. model from device-info).
    DeviceName(String),
    Finished { ok: bool, message: String },
}

pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);

    fn info(&self, msg: impl Into<String>) where Self: Sized {
        self.emit(Event::Log(Level::Info, msg.into()));
    }
    fn warn(&self, msg: impl Into<String>) where Self: Sized {
        self.emit(Event::Log(Level::Warn, msg.into()));
    }
}

impl<F: Fn(Event) + Send + Sync> EventSink for F {
    fn emit(&self, event: Event) {
        self(event)
    }
}

/// Sink that drops everything (tests, dry runs).
pub struct NullSink;
impl EventSink for NullSink {
    fn emit(&self, _event: Event) {}
}

/// Cooperative cancellation flag shared between UI and worker thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
