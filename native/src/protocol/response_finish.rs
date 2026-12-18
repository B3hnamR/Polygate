use super::{Responses, Value, emit, json};

impl Responses {
    pub fn finish(&mut self, model: &str, reason: &str, usage: Value, out: &mut Vec<u8>) {
        for i in 0..self.items.len() {
            let item = &mut self.items[i];
            if !item.ready {
                if item.value["call_id"] == "" {
                    item.value["call_id"] = json!(format!("call_{i}"));
                }
                if item.value["name"] == "" {
                    item.value["name"] = json!("unknown");
                }
                item.ready = true;
                self.append(i, "", out);
            }
        }

        let incomplete = match reason {
            "length" => Some("max_output_tokens"),
            "content_filter" => Some("content_filter"),
            _ => None,
        };
        let status = if incomplete.is_some() {
            "incomplete"
        } else {
            "completed"
        };
        let mut response = self.envelope(model, status);
        if let Some(reason) = incomplete {
            response["incomplete_details"] = json!({"reason":reason});
        }
        if let Some(i) = self.message {
            emit(
                out,
                "response.output_text.done",
                json!({"output_index":i,"content_index":0,"text":self.items[i].buffer}),
            );
        }
        for (i, item) in self.items.iter_mut().enumerate() {
            item.value["status"] = json!(status);
            if item.message {
                item.value["id"] = json!(format!("msg_{}", self.id));
                item.value["content"] =
                    json!([{"type":"output_text","text":item.buffer,"annotations":[]}]);
            } else {
                item.value["arguments"] = json!(item.buffer);
                emit(
                    out,
                    "response.function_call_arguments.done",
                    json!({"output_index":i,"item_id":item.value["id"],"arguments":item.buffer}),
                );
            }
        }
        let mut output = Vec::new();
        for (i, item) in self.items.drain(..).enumerate() {
            emit(
                out,
                "response.output_item.done",
                json!({"output_index":i,"item":item.value}),
            );
            output.push(item.value);
        }
        response["output"] = Value::Array(output);
        response["usage"] = usage;
        emit(
            out,
            &format!("response.{status}"),
            json!({"response":response}),
        );
    }
}
