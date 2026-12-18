use super::events::emit;
use serde_json::Value;
use std::collections::VecDeque;

const ADDED: &str = "response.output_item.added";

struct Event {
    index: usize,
    kind: &'static str,
    data: Value,
}

#[derive(Default)]
pub(super) struct Order {
    next: usize,
    waiting: VecDeque<Event>,
}

impl Order {
    fn ready(&self, event: &Event) -> bool {
        if event.kind == ADDED {
            event.index == self.next
        } else {
            event.index < self.next
        }
    }

    // A late identity can unlock events already received for subsequent items.
    // Drain those before queuing the newly identified call's argument deltas.
    pub fn send(&mut self, index: usize, kind: &'static str, data: Value, out: &mut Vec<u8>) {
        let first = Event { index, kind, data };
        if !self.ready(&first) {
            self.waiting.push_back(first);
            return;
        }
        emit(out, kind, first.data);
        if kind != ADDED {
            return;
        }
        self.next += 1;
        while let Some(at) = self.waiting.iter().position(|e| self.ready(e)) {
            let event = self.waiting.remove(at).unwrap();
            emit(out, event.kind, event.data);
            if event.kind == ADDED {
                self.next += 1;
            }
        }
    }
}
