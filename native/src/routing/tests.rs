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
        agent: false,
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
    r.agent = true;
    r.rows[1].tools = None;
    assert_eq!(r.select().picks, [3, 4, 2]);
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
#[ignore = "requires the compatibility Bun runtime"]
fn routing_parity() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("bun")
        .current_dir("..")
        .args(["test", "./scripts/routing-reference.test.ts"])
        .env("PG_PARITY_DIR", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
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
    let bytes = std::fs::read(dir.path().join("exact.json")).unwrap();
    let lookups: Vec<ExactCase> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(lookups.len(), 10);
    for case in lookups {
        assert_eq!(
            case.request.resolve(),
            case.expected,
            "lookup {}",
            case.request.id
        );
    }
    let bytes = std::fs::read(dir.path().join("routing.json")).unwrap();
    let cases: Vec<Case> = serde_json::from_slice(&bytes).unwrap();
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
