//! Guard against silent coverage loss if a recorded list is truncated or emptied.
//! Behavioral comparisons live in the individual parity tests.
use serde_json::Value;

#[test]
fn reference_fixture_dimensions_are_stable() {
    for (name, dimensions) in [
        ("catalog", &[("", 864)][..]),
        ("compatible", &[("", 85)]),
        ("events", &[("", 12)]),
        ("inputs", &[("", 22)]),
        ("protocol", &[("", 18)]),
        ("routing", &[("", 16)]),
        ("streams", &[("", 16)]),
        (
            "dispatch",
            &[
                ("/decisions", 352),
                ("/charges", 144),
                ("/bounds", 96),
                ("/health", 512),
            ],
        ),
        (
            "metrics",
            &[
                ("/reports", 3),
                ("/usage", 4),
                ("/labels", 5),
                ("/state", 7),
            ],
        ),
        ("vault", &[("/settings", 7), ("/changed", 7)]),
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/parity")
            .join(format!("{name}.json"));
        let data: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for &(pointer, expected) in dimensions {
            let count = match data.pointer(pointer) {
                Some(Value::Array(rows)) => rows.len(),
                Some(Value::Object(fields)) => fields.len(),
                _ => panic!("missing collection {name}{pointer}"),
            };
            assert_eq!(count, expected, "{name}{pointer}");
        }
    }
}
