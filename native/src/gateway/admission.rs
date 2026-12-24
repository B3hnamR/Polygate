//! One ordered stream of acquisitions, releases and live limit changes per worker.
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(super) enum Command {
    Acquire {
        id: u64,
        key: String,
        limit: u64,
        max: u64,
        capacity: u64,
    },
    Release {
        id: u64,
    },
    Configure {
        max: u64,
    },
}

struct Ticket {
    id: u64,
    key: String,
    limit: u64,
}

#[derive(Default)]
pub(super) struct Queue {
    active: HashMap<u64, String>,
    counts: HashMap<String, u64>,
    waiting: VecDeque<Ticket>,
    max: u64,
}

impl Queue {
    pub(super) fn counts(&self)->(usize,usize){(self.active.len(),self.waiting.len())}
    fn available(&self, t: &Ticket) -> bool {
        (self.max == 0 || self.active.len() < self.max as usize)
            && (t.limit == 0 || self.counts.get(&t.key).copied().unwrap_or_default() < t.limit)
    }

    fn grant(&mut self, t: Ticket) {
        *self.counts.entry(t.key.clone()).or_default() += 1;
        self.active.insert(t.id, t.key);
    }

    pub(super) fn apply(&mut self, command: Command) -> Vec<(u64, bool)> {
        match command {
            Command::Acquire {
                id,
                key,
                limit,
                max,
                capacity,
            } => {
                self.max = max;
                let ticket = Ticket { id, key, limit };
                if self.available(&ticket) {
                    self.grant(ticket);
                    return vec![(id, true)];
                }
                if self.waiting.len() >= capacity as usize {
                    return vec![(id, false)];
                }
                self.waiting.push_back(ticket);
                return vec![];
            }
            Command::Configure { max } => self.max = max,
            Command::Release { id } => {
                let Some(key) = self.active.remove(&id) else {
                    self.waiting.retain(|t| t.id != id);
                    return vec![];
                };
                if let Some(count) = self.counts.get_mut(&key) {
                    *count -= 1;
                    if *count == 0 {
                        self.counts.remove(&key);
                    }
                }
            }
        }
        // Keep FIFO order among eligible callers. A blocked key cannot stall another.
        let mut granted = Vec::new();
        let mut i = 0;
        while i < self.waiting.len() {
            if self.max > 0 && self.active.len() >= self.max as usize {
                break;
            }
            if self.available(&self.waiting[i]) {
                let ticket = self.waiting.remove(i).unwrap();
                granted.push((ticket.id, true));
                self.grant(ticket);
            } else {
                i += 1;
            }
        }
        granted
    }
}

#[cfg(test)]
mod tests {
    use super::{Command::*, Queue};
    fn acquire(id: u64, key: &str) -> super::Command {
        Acquire {
            id,
            key: key.into(),
            limit: 1,
            max: 2,
            capacity: 2,
        }
    }
    #[test]
    fn bounded_fifo_skips_blocked_keys() {
        let mut q = Queue::default();
        for (id, key) in [(1, "a"), (2, "b"), (3, "a"), (4, "c")] {
            q.apply(acquire(id, key));
        }
        assert_eq!(q.apply(acquire(5, "b")), [(5, false)]);
        assert_eq!(q.apply(Release { id: 2 }), [(4, true)]);
        assert!(q.apply(Release { id: 2 }).is_empty());
        assert_eq!(q.apply(Release { id: 1 }), [(3, true)]);
        assert_eq!(q.active.len(), 2);
    }
    #[test]
    fn cancellation_and_live_limits() {
        let mut q = Queue::default();
        for id in 1..=4 {
            q.apply(acquire(id, &id.to_string()));
        }
        q.apply(Release { id: 3 });
        assert_eq!(q.apply(Configure { max: 0 }), [(4, true)]);
        for id in 1..=4 {
            q.apply(Release { id });
        }
        assert!(q.active.is_empty() && q.waiting.is_empty() && q.counts.is_empty());
    }
}
