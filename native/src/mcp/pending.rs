//! Outbound JSON-RPC requests are scoped to one server connection. Only
//! integer identities and monotonic millisecond deadlines cross this boundary.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
};

const MAX_JS_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Default)]
struct Queue {
    sequence: u64,
    outstanding: HashMap<u64, u64>,
    deadlines: BTreeSet<(u64, u64)>,
}

impl Queue {
    fn begin(&mut self, deadline: u64) -> Option<u64> {
        if self.sequence >= MAX_JS_INTEGER || deadline > MAX_JS_INTEGER {
            return None;
        }
        self.sequence += 1;
        let id = self.sequence;
        self.outstanding.insert(id, deadline);
        self.deadlines.insert((deadline, id));
        Some(id)
    }
    fn settle(&mut self, id: u64) -> bool {
        let Some(deadline) = self.outstanding.remove(&id) else {
            return false;
        };
        self.deadlines.remove(&(deadline, id))
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Command {
    Open,
    Begin { connection: u32, deadline: u64 },
    Settle { connection: u32, id: u64 },
    Next { connection: u32 },
    Close { connection: u32 },
}

#[derive(Default)]
struct Registry {
    sequence: u32,
    queues: HashMap<u32, Queue>,
}

impl Registry {
    fn apply(&mut self, command: Command) -> Option<Value> {
        use Command::*;
        Some(match command {
            Open => {
                let id = self.sequence.checked_add(1)?;
                self.sequence = id;
                self.queues.insert(id, Queue::default());
                json!(id)
            }
            Begin {
                connection,
                deadline,
            } => json!(self.queues.get_mut(&connection)?.begin(deadline)?),
            Settle { connection, id } => json!(self.queues.get_mut(&connection)?.settle(id)),
            Next { connection } => json!(self.queues.get(&connection)?.deadlines.first()),
            Close { connection } => json!(self.queues.remove(&connection).is_some()),
        })
    }
}

thread_local! {static REGISTRY:RefCell<Registry>=RefCell::new(Registry::default());}

pub(super) fn update(command: Command) -> Option<Vec<u8>> {
    REGISTRY.with(|cell| serde_json::to_vec(&cell.borrow_mut().apply(command)?).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;

    #[test]
    fn replies_are_isolated_and_ordered_by_deadline_then_id() {
        let mut r = Registry::default();
        for connection in 1..=2 {
            assert_eq!(r.apply(Open), Some(json!(connection)));
            for deadline in [200, 100, 100] {
                r.apply(Begin {
                    connection,
                    deadline,
                })
                .unwrap();
            }
        }
        let next = || Next { connection: 1 };
        assert_eq!(r.apply(next()), Some(json!([100, 2])));
        for (id, removed) in [(2, true), (2, false), (1, true)] {
            assert_eq!(r.apply(Settle { connection: 1, id }), Some(json!(removed)));
        }
        assert_eq!(r.apply(next()), Some(json!([100, 3])));
        assert_eq!(r.apply(Next { connection: 2 }), Some(json!([100, 2])));
        r.apply(Close { connection: 1 }).unwrap();
        assert!(r.apply(next()).is_none());
        assert_eq!(r.apply(Close { connection: 1 }), Some(json!(false)));
    }
}
