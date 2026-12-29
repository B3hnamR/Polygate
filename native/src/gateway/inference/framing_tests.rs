use super::*;
use std::convert::Infallible;

fn frames(eol: &str, size: usize, choices: usize) -> Body {
    let chunks = if choices == 1 {
        vec![
            (0, "Hello ", None),
            (0, "world", None),
            (0, "", Some("stop")),
        ]
    } else {
        vec![
            (0, "A1 ", None),
            (1, "B1 ", None),
            (0, "A2", None),
            (1, "B2", Some("length")),
            (0, "", Some("stop")),
        ]
    };
    let mut raw = String::new();
    for (index, text, finish) in chunks {
        let v = json!({"model":"m","id":"c","object":"chat.completion.chunk",
            "choices":[{"index":index,"delta":{"content":text},"finish_reason":finish}]});
        raw.push_str(&format!("data: {v}{eol}{eol}"));
    }
    raw.push_str(&format!("data: [DONE]{eol}{eol}"));
    let parts: Vec<_> = raw
        .as_bytes()
        .chunks(size)
        .map(|p| Ok::<_, Infallible>(p.to_vec()))
        .collect();
    Body::from_stream(futures_util::stream::iter(parts))
}

#[tokio::test]
async fn collect_preserves_line_endings_across_chunks() {
    for eol in ["\n", "\r\n", "\r"] {
        for size in [1, 3, 7, 1000] {
            let (answer, _) = collect(
                frames(eol, size, 1),
                Observer::new(1, None),
                Duration::from_secs(2),
            )
            .await;
            let reply = answer.unwrap_or_else(|e| panic!("{eol:?} size {size}: {e}"));
            assert_eq!(reply["choices"][0]["message"]["content"], "Hello world");
            assert_eq!(reply["choices"][0]["finish_reason"], "stop");
        }
    }
}

#[tokio::test]
async fn interleaved_choices_keep_independent_text_and_finish_reasons() {
    let (answer, _) = collect(
        frames("\n", 9, 2),
        Observer::new(2, None),
        Duration::from_secs(2),
    )
    .await;
    let reply = answer.unwrap();
    let choices = reply["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 2);
    for (i, text, finish) in [(0, "A1 A2", "stop"), (1, "B1 B2", "length")] {
        assert_eq!(choices[i]["index"], i);
        assert_eq!(choices[i]["message"]["content"], text);
        assert_eq!(choices[i]["finish_reason"], finish);
    }
}

#[tokio::test]
async fn relay_preserves_protocol_across_line_endings() {
    let variable = regex::Regex::new(r#"(resp_|msg_)[0-9a-f-]+|"created_at":\d+"#).unwrap();
    for format in [None, Some(Format::Responses), Some(Format::Anthropic)] {
        let mut baseline = None;
        for eol in ["\n", "\r\n", "\r"] {
            let body = relay(
                frames(eol, 5, 1),
                Observer::new(1, None),
                format,
                "m",
                Duration::from_secs(2),
                Box::new(|_, _| {}),
            );
            let out = axum::body::to_bytes(body, 65536).await.unwrap();
            let text = variable
                .replace_all(std::str::from_utf8(&out).unwrap(), "#")
                .into_owned();
            assert!(
                text.contains("world") && !text.contains("mid-reply"),
                "{eol:?} {text}"
            );
            assert_eq!(baseline.get_or_insert_with(|| text.clone()), &text);
        }
    }
}

#[test]
fn split_crlf_and_unterminated_done_are_observed_exactly_once() {
    let mut observer = Observer::new(1, None);
    let mut out = observer.push(b"data: {\"a\":1}\r");
    out.extend(observer.push(b"\n\r\ndata: [DONE]"));
    assert!(!observer.done);
    out.extend(observer.end());
    assert!(observer.done);
    assert_eq!(out, b"data: {\"a\":1}\n\ndata: [DONE]\n\n");
    assert!(observer.end().is_empty());

    let mut observer = Observer::new(1, None);
    let mut out = observer.push(b"data: x\n\n");
    out.extend(observer.push(b"data: y\n\n"));
    assert_eq!(out, b"data: x\n\ndata: y\n\n");
}

#[tokio::test]
async fn multiline_reasoning_reaches_the_collected_message() {
    let wire = r#"data:{"choices":[{"index":0,"delta":{"reasoning":"thought"},
data:"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}

data: [DONE]

"#;
    for size in [1, 5, wire.len()] {
        let mut observer = Observer::new(1, None);
        let mut output = Vec::new();
        for part in wire.as_bytes().chunks(size) {
            output.extend(observer.push(part));
        }
        output.extend(observer.end());
        let reply = assemble(&output, true);
        assert_eq!(
            reply["choices"][0]["message"]["reasoning_content"],
            "thought"
        );
        assert_eq!(
            String::from_utf8(output)
                .unwrap()
                .matches("thought")
                .count(),
            1
        );
    }
    let (result, _) = collect(
        Body::from(wire),
        Observer::new(1, None),
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(
        result.unwrap()["choices"][0]["message"]["reasoning_content"],
        "thought"
    );
}
