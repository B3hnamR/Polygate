use super::*;

fn sample() -> Request {
    let rows = (0..5)
        .map(|i| Candidate {
            priority: 0.0,
            score: 70.0 - i as f64,
            penalty: 0.0,
            latency: (5 - i) as f64,
            reasoning: false,
            tools: Some(true),
            images: Some(true),
            context: 4096,
            routed: true,
        })
        .collect();
    Request {
        id: 0,
        fallback: true,
        chain: false,
        steps: vec![Step::Auto(Mode::Default)],
        needs: Needs {
            tokens: 100,
            images: true,
            tools: false,
        },
        rows,
    }
}

#[test]
fn chain_deduplicates_and_preserves_named_order() {
    let mut r = sample();
    r.fallback = false;
    r.chain = true;
    r.steps = vec![
        Step::Named(3),
        Step::Auto(Mode::Fast),
        Step::Named(2),
        Step::Named(1),
    ];
    let plan = r.select();
    assert_eq!(plan.picks, [3, 4, 2, 1]);
    assert_eq!(plan.reports[0].selected, [4, 3, 2]);
}

#[test]
fn smart_cutoff_uses_unadjusted_score() {
    let mut r = sample();
    r.steps = vec![Step::Auto(Mode::Smart)];
    r.rows[0].penalty = 8.0;
    r.rows[1].score = 64.0;
    r.rows[2].priority = 5.0;
    assert_eq!(r.select().picks, [3, 4, 0]);
}

#[test]
fn skip_reasons_stop_at_final_pick() {
    let mut r = sample();
    r.rows[0].routed = false;
    r.rows[1].images = Some(false);
    r.rows[4].context = 50;
    let plan = r.select();
    assert_eq!(plan.picks, [2, 3]);
    assert_eq!(plan.reports[0].skipped, [0, 1]);
    for row in &mut r.rows {
        row.images = Some(false);
    }
    let relaxed = r.select();
    assert_eq!(relaxed.picks, [1, 2, 3]);
    assert!(relaxed.reports[0].relaxed);
    for row in &mut r.rows {
        row.routed = false;
    }
    assert_eq!(r.select().picks, [0, 1, 2]);
}

#[test]
fn routing_parity() {
    #[derive(serde::Deserialize)]
    struct Case {
        request: Request,
        expected: Vec<usize>,
    }
    #[derive(serde::Deserialize)]
    struct ExactCase {
        request: super::exact::Lookup,
        expected: Option<usize>,
    }
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/parity/exact.json"
    ));
    let lookups: Vec<ExactCase> = serde_json::from_slice(bytes).unwrap();
    assert_eq!(lookups.len(), 10);
    for case in lookups {
        assert_eq!(
            case.request.resolve(),
            case.expected,
            "lookup {}",
            case.request.id
        );
    }
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/parity/routing.json"
    ));
    let cases: Vec<Case> = serde_json::from_slice(bytes).unwrap();
    assert_eq!(cases.len(), 16);
    for case in cases {
        assert_eq!(
            case.request.select().picks,
            case.expected,
            "case {}",
            case.request.id
        );
    }
}

#[test]
fn routing_smoke_selects_retries_resolves_and_reconciles() {
    use serde_json::json;
    let mut r = sample();
    r.fallback = false;
    r.needs = Needs {
        tokens: 128,
        tools: true,
        images: false,
    };
    r.rows.truncate(4);
    for (row, latency) in r.rows.iter_mut().zip([50., 20., 25., 10.]) {
        row.priority = 1.;
        row.score = 60.;
        row.latency = latency;
        row.context = 1024;
    }
    r.rows[0].score = 72.;
    r.rows[0].tools = Some(false);
    r.rows[1].routed = false;
    r.rows[3].reasoning = true;
    let auto = r.select();
    assert_eq!(auto.picks, [3]);
    assert_eq!(auto.reports[0].selected, [3]);
    assert_eq!(auto.reports[0].skipped, [0]);
    assert_eq!(
        serde_json::to_value(auto.retry).unwrap()["server_errors"],
        false
    );
    r.chain = true;
    r.steps = vec![
        Step::Named(2),
        Step::Auto(Mode::Fast),
        Step::Auto(Mode::Smart),
    ];
    let chain = r.select();
    assert_eq!(chain.picks, [2, 3]);
    let retry = serde_json::to_value(chain.retry).unwrap();
    let statuses = retry["statuses"].as_array().unwrap();
    assert!(statuses.contains(&json!(403)));
    assert!(!statuses.contains(&json!(400)));
    let lookup = |rows| {
        serde_json::from_value::<exact::Lookup>(json!({"id":1,"rows":rows}))
            .unwrap()
            .resolve()
    };
    let mut row = json!({"canonical":false,"upstream":true,"display":false,"alias":false,
       "cooling":false,"priority":1,"score":60,"latency":50});
    let mut other = row.clone();
    other["canonical"] = json!(true);
    other["cooling"] = json!(true);
    assert_eq!(lookup(json!([row, other])), Some(1));
    row["upstream"] = json!(false);
    assert_eq!(lookup(json!([row])), None);
    let refresh:reconcile::Refresh=serde_json::from_value(json!({
        "id":1,"kind":"openai","selected":false,"authoritative":true,"now":700000000,
        "rows":[{"seen":true,"absent":true,"available":false,"checked":0},
        {"seen":false,"absent":false,"available":true,"checked":700000000},
        {"seen":false,"absent":false,"available":true,"checked":0}],
        "features":[{"code":true,"thinker":false,"light":false,"large":true,"context":0,
        "knownContext":0,"priorContext":0,"output":8192,"knownOutput":0,"priorOutput":0,"learned":0,
        "reasoning":false,"knownReasoning":false,"priorReasoning":false,"tools":false,"images":true}]
    })).unwrap();
    assert_eq!(
        serde_json::to_value(refresh.plan()).unwrap(),
        json!({
        "actions":["retry","keep","missing"],"capabilities":[{"output":8192,"context":0,
        "reasoning":false,"tools":false,"images":true,"priority":100,"score":75}]})
    );
}
