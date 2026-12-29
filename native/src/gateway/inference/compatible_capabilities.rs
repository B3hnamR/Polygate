//! Normalize only recognized OpenAI-compatible catalog fields.
use super::{ModelRecord, Value};

fn limit(values: &[&Value]) -> u64 {
    values
        .iter()
        .find_map(|v| {
            let n = if let Some(raw) = v.as_str() {
                if !raw.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                raw.parse::<u64>().ok()?
            } else {
                let value = v.as_f64()?;
                if value.fract() != 0.0 {
                    return None;
                }
                value as u64
            };
            (1..=9_007_199_254_740_991).contains(&n).then_some(n)
        })
        .unwrap_or_default()
}

pub(super) fn record(row: &Value) -> ModelRecord {
    let params = row["supported_parameters"]
        .as_array()
        .filter(|v| !v.is_empty());
    let supports = |name: &str| params.is_some_and(|p| p.iter().any(|v| v == name));
    let inputs = [
        &row["modalities"]["input"],
        &row["architecture"]["input_modalities"],
        &row["input_modalities"],
    ];
    let images = inputs
        .into_iter()
        .find(|v| !v.is_null())
        .and_then(Value::as_array)
        .map(|a| {
            a.iter().filter_map(Value::as_str).any(|s| {
                s.split('/')
                    .next()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
            })
        });
    ModelRecord {
        context: limit(&[
            &row["context_length"],
            &row["context_window"],
            &row["top_provider"]["context_length"],
        ]),
        output: limit(&[
            &row["maxOutput"],
            &row["max_output_tokens"],
            &row["max_completion_tokens"],
            &row["top_provider"]["max_completion_tokens"],
        ]),
        tools: row["tool_call"]
            .as_bool()
            .unwrap_or_else(|| params.is_none() || supports("tools")),
        reasoning: row["reasoning"]
            .as_bool()
            .unwrap_or_else(|| supports("reasoning") || supports("reasoning_effort")),
        images,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::model_registry::ModelRegistry;
    use serde_json::json;

    #[test]
    fn compatible_aliases_precede_history_and_honor_learned_limits() {
        let models = ModelRegistry::default();
        let make = |row| ModelRecord {
            id: "p/m".into(),
            upstream_id: "m".into(),
            provider_id: "p".into(),
            ..record(&row)
        };
        models.upsert(make(json!({"context_length":4096,"maxOutput":512,"reasoning":true,"input_modalities":["IMAGE/png"]})));
        let mut old = models.get("p/m").unwrap();
        old.learned_output = 2048;
        models.upsert(old);
        let fresh = make(
            json!({"context_window":"8192","top_provider":{"context_length":32768,"max_completion_tokens":4096},"supported_parameters":["reasoning_effort","private-option"]}),
        );
        models
            .publish_compatible("p", vec![fresh], &[], true, 1)
            .unwrap();
        let row = models.get("p/m").unwrap();
        assert_eq!(
            (
                row.context,
                row.output,
                row.reasoning,
                row.tools,
                row.images
            ),
            (8192, 2048, true, false, Some(true))
        );
        models
            .publish_compatible(
                "p",
                vec![make(json!({"input_modalities":["text"]}))],
                &[],
                true,
                2,
            )
            .unwrap();
        let row = models.get("p/m").unwrap();
        assert_eq!(
            (row.context, row.output, row.reasoning, row.images),
            (8192, 2048, true, Some(false))
        );
    }

    #[test]
    fn compatible_explicit_flags_win_and_invalid_aliases_are_skipped() {
        let explicit = record(
            &json!({"context_length":32768,"context_window":512,"maxOutput":2048,"max_output_tokens":1024,"reasoning":false,"tool_call":true,"supported_parameters":["reasoning"]}),
        );
        assert_eq!(
            (
                explicit.context,
                explicit.output,
                explicit.reasoning,
                explicit.tools
            ),
            (32768, 2048, false, true)
        );
        let inferred = record(
            &json!({"max_output_tokens":"-1","max_completion_tokens":"4096","supported_parameters":["tools","reasoning"],"top_provider":{"context_length":65536}}),
        );
        assert_eq!(
            (
                inferred.context,
                inferred.output,
                inferred.reasoning,
                inferred.tools
            ),
            (65536, 4096, true, true)
        );
        assert_eq!(inferred.images, None);
        for bad in [
            json!(-1),
            json!(0),
            json!(1.5),
            json!("+100"),
            json!("9007199254740992"),
            json!(" 56"),
        ] {
            assert_eq!(limit(&[&bad, &json!(12)]), 12);
        }
    }
}
