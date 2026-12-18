use super::{
    Format, common::usage, events::failure, message_stream::Message, response_stream::Responses,
};
use serde_json::{Value, json};

enum Target {
    Message(Message),
    Response(Responses),
}

pub(super) struct Transcript {
    target: Target,
    started: bool,
    terminal: bool,
    reason: String,
    tokens: Value,
}

impl Transcript {
    pub fn new(format: Format) -> Option<Self> {
        let target = match format {
            Format::Anthropic => Target::Message(Message::default()),
            Format::Responses => Target::Response(Responses::default()),
            Format::Completions => return None,
        };
        Some(Self {
            target,
            started: false,
            terminal: false,
            reason: String::new(),
            tokens: Value::Null,
        })
    }
    pub fn begin(&mut self, model: &str, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        match &self.target {
            Target::Message(m) => m.begin(model, out),
            Target::Response(r) => r.begin(model, out),
        }
    }
    pub fn feed(&mut self, chunk: &Value, out: &mut Vec<u8>) -> bool {
        if !chunk["error"].is_null() {
            failure(out, &chunk["error"]);
            return true;
        }
        if !chunk["usage"].is_null() {
            self.tokens = chunk["usage"].clone();
        }
        let choice = &chunk["choices"][0];
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.reason = reason.into();
            self.terminal = true;
        }
        match &mut self.target {
            Target::Message(m) => m.feed(&choice["delta"], out),
            Target::Response(r) => r.feed(&choice["delta"], out),
        }
        false
    }
    pub fn finish(&mut self, model: &str, done: bool, out: &mut Vec<u8>) {
        if !done && !self.terminal {
            failure(out, &json!({"message":"upstream stream ended mid-reply"}));
            return;
        }
        let chat = json!({"usage":self.tokens});
        match &mut self.target {
            Target::Message(m) => m.finish(&self.reason, usage(&chat, false), out),
            Target::Response(r) => r.finish(model, &self.reason, usage(&chat, true), out),
        }
    }
}
