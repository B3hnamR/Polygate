use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Usage {
    input: Option<f64>,
    read: Option<f64>,
    created: Option<f64>,
    output: Option<f64>,
    thinking: Option<f64>,
}

impl Usage {
    pub fn merge(&mut self, usage: &Value) {
        for (field, key) in [
            (&mut self.input, "input_tokens"),
            (&mut self.read, "cache_read_input_tokens"),
            (&mut self.created, "cache_creation_input_tokens"),
            (&mut self.output, "output_tokens"),
            (&mut self.thinking, "thinking_tokens"),
        ] {
            if let Some(n) = usage[key].as_f64().filter(|n| n.is_finite() && *n >= 0.) {
                *field = Some(n);
            }
        }
    }

    pub fn counters(&self) -> Option<Value> {
        let mut result = json!({});
        let prompt = self.input.or(self.read).or(self.created).map(|_| {
            self.input.unwrap_or_default()
                + self.read.unwrap_or_default()
                + self.created.unwrap_or_default()
        });
        if let Some(n) = prompt {
            result["prompt_tokens"] = json!(n);
            result["prompt_tokens_details"] =
                json!({"cached_tokens":self.read.unwrap_or_default()});
        }
        if let Some(n) = self.output {
            result["completion_tokens"] = json!(n);
            if let Some(thinking) = self.thinking {
                result["completion_tokens_details"] = json!({"reasoning_tokens":thinking});
            }
            if let Some(input) = prompt {
                result["total_tokens"] = json!(input + n);
            }
        }
        (self.output.is_some() || prompt.is_some()).then_some(result)
    }
}
