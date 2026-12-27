use chrono::Local;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    timestamp: String,
    source: String,
    level: String,
    message: String,
}

#[derive(Clone)]
pub struct Logs {
    tx: broadcast::Sender<LogEntry>,
    history: Arc<Mutex<History>>,
}

struct History {
    entries: VecDeque<LogEntry>,
    limit: usize,
}

impl History {
    fn trim(&mut self) {
        let excess = self.entries.len().saturating_sub(self.limit);
        self.entries.drain(..excess);
    }
}

impl Logs {
    pub fn new(limit: usize) -> Self {
        Self {
            tx: broadcast::channel(100).0,
            history: Arc::new(Mutex::new(History {
                entries: VecDeque::new(),
                limit,
            })),
        }
    }

    pub fn set_limit(&self, limit: usize) {
        let mut history = self.history.lock().unwrap();
        history.limit = limit;
        history.trim();
    }

    pub fn push(&self, source: &str, level: &str, message: impl Into<String>) {
        let entry = LogEntry {
            timestamp: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            source: source.into(),
            level: level.into(),
            message: message.into(),
        };
        let mut history = self.history.lock().unwrap();
        history.entries.push_back(entry.clone());
        history.trim();
        let _ = self.tx.send(entry);
    }

    pub fn subscribe(&self) -> (VecDeque<LogEntry>, broadcast::Receiver<LogEntry>) {
        // Keep the snapshot and subscription on the same side of every push.
        let history = self.history.lock().unwrap();
        (history.entries.clone(), self.tx.subscribe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_history_immediately_and_replay_in_order() {
        let logs = Logs::new(4);
        for n in 0..4 {
            logs.push("Test", "info", n.to_string());
        }
        logs.set_limit(2);
        let (history, mut rx) = logs.subscribe();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].message, "2");
        assert_eq!(history[1].message, "3");
        logs.push("Test", "info", "4");
        assert_eq!(rx.try_recv().unwrap().message, "4");
        assert_eq!(logs.subscribe().0.len(), 2);
    }
}
