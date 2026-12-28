mod anthropic;
mod common;
mod completions;
mod events;
pub(crate) mod input;
mod message_stream;
mod output_order;
mod response_stream;
mod responses;
pub(crate) mod sse;
mod transcript;

use serde_json::Value;

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Anthropic,
    Responses,
    Completions,
}

impl Format {
    pub fn route(path: &str) -> Option<Self> {
        match path {
            "/v1/messages" => Some(Self::Anthropic),
            "/v1/responses" => Some(Self::Responses),
            "/v1/completions" => Some(Self::Completions),
            _ => None,
        }
    }

    pub fn convert(self, chat: &Value, model: &str) -> Option<Value> {
        match self {
            Self::Anthropic => Some(anthropic::message(chat, model)),
            Self::Responses => Some(responses::response(chat, model)),
            Self::Completions => completions::completion(chat, model, false),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stream_tests;

#[cfg(test)]
mod history_tests;
