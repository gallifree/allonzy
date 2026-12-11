//! Keeps the latest log lines so that the service can show them in frontends.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::{collections::VecDeque, sync::Mutex, time::SystemTime};
use tokio::sync::Notify;

type Line = (SystemTime, String);

const LIMIT: usize = 200;

static BUFFER: Mutex<Buffer> = Mutex::new(Buffer::new());
static NEW_LINES: Notify = Notify::const_new();

struct Buffer {
    lines: VecDeque<Line>,
    /// number of lines at the end that were not taken yet
    new: usize,
}

impl Buffer {
    const fn new() -> Self {
        Self {
            lines: VecDeque::new(),
            new: 0,
        }
    }

    fn push(&mut self, line: Line) {
        if self.lines.len() == LIMIT {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.new = (self.new + 1).min(LIMIT);
    }

    fn take_new(&mut self) -> Vec<Line> {
        let old = self.lines.len() - std::mem::take(&mut self.new);
        self.lines.iter().skip(old).cloned().collect()
    }
}

struct Logger<L>(L);

impl<L: Log> Log for Logger<L> {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        self.0.log(record);
        // sending lines to the frontends logs at debug level, which must not create new lines
        if record.level() <= Level::Info && self.0.enabled(record.metadata()) {
            let line = format!("{:<5} {}", record.level(), record.args());
            BUFFER.lock().expect("lock").push((SystemTime::now(), line));
            NEW_LINES.notify_one();
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

pub fn init(env: env_logger::Env) {
    let logger = env_logger::Builder::from_env(env).build();
    let level = logger.filter();
    init_with(logger, level);
}

/// Logs to `logger` and frontends.
pub fn init_with(logger: impl Log + 'static, level: LevelFilter) {
    log::set_max_level(level);
    log::set_boxed_logger(Box::new(Logger(logger))).expect("logger is only set once");
}

/// Waits for lines that were not taken yet.
pub(crate) async fn changed() {
    NEW_LINES.notified().await;
}

pub(crate) fn take_new() -> Vec<Line> {
    BUFFER.lock().expect("lock").take_new()
}

pub(crate) fn history() -> Vec<Line> {
    BUFFER.lock().expect("lock").lines.iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer() {
        let mut buffer = Buffer::new();
        let push = |b: &mut Buffer, n: usize| b.push((SystemTime::now(), n.to_string()));
        push(&mut buffer, 0);
        assert_eq!(buffer.take_new().len(), 1);
        assert!(buffer.take_new().is_empty());
        (1..=LIMIT + 5).for_each(|n| push(&mut buffer, n));
        assert_eq!(buffer.take_new().len(), LIMIT);
        assert_eq!(buffer.lines.back().unwrap().1, (LIMIT + 5).to_string());
        assert!(buffer.take_new().is_empty());
    }
}
