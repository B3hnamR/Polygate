//! Pure ordering decisions over anonymous, request-local account snapshots.
use super::provider_bridge::transform;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Qwenwork {
        ready: Vec<bool>,
        selected: Option<usize>,
        manual: Option<usize>,
        rotate: bool,
    },
    Workbuddy {
        rows: Vec<(Option<f64>, usize)>,
        mode: Mode,
        cursor: usize,
        random: f64,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Sequential,
    RoundRobin,
    Weighted,
}

fn qwen(
    ready: &[bool],
    selected: Option<usize>,
    manual: Option<usize>,
    rotate: bool,
) -> Vec<usize> {
    let next = manual.filter(|&i| ready.get(i) == Some(&true));
    let current = selected.filter(|&i| i < ready.len());
    let start = next.unwrap_or_else(|| current.map_or(0, |i| i + usize::from(rotate)));
    (start..ready.len())
        .chain(0..start)
        .filter(|&i| ready[i])
        .collect()
}

fn buddy(rows: &[(Option<f64>, usize)], mode: Mode, cursor: usize, random: f64) -> Option<usize> {
    if rows.is_empty() || !(0.0..1.0).contains(&random) {
        return None;
    }
    match mode {
        Mode::Sequential => Some(0),
        Mode::RoundRobin => Some(cursor % rows.len()),
        Mode::Weighted => {
            let weight = |(credit, active): &(Option<f64>, usize)| {
                credit.unwrap_or(1.).max(1.).sqrt() / (1. + *active as f64)
            };
            let mut draw = random * rows.iter().map(weight).sum::<f64>();
            Some(
                rows.iter()
                    .position(|row| {
                        draw -= weight(row);
                        draw <= 0.
                    })
                    .unwrap_or(0),
            )
        }
    }
}

fn normalize(input: &[u8]) -> Option<Vec<u8>> {
    let indices = match serde_json::from_slice::<Request>(input).ok()? {
        Request::Qwenwork {
            ready,
            selected,
            manual,
            rotate,
        } => qwen(&ready, selected, manual, rotate),
        Request::Workbuddy {
            rows,
            mode,
            cursor,
            random,
        } => vec![buddy(&rows, mode, cursor, random)?],
    };
    serde_json::to_vec(&indices).ok()
}

/// # Safety
/// Caller owns separate live readable input and writable output buffers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_provider_schedule_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { transform(normalize, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qwen_schedule_is_a_permutation_of_ready_accounts() {
        let ready = [true, false, true];
        assert_eq!(qwen(&ready, Some(0), None, true), [2, 0]);
        assert_eq!(qwen(&ready, Some(0), Some(0), true), [0, 2]);
        for mask in 0u8..16 {
            let ready = [1, 2, 4, 8].map(|bit| mask & bit != 0);
            let expected: Vec<_> = (0..4).filter(|&i| ready[i]).collect();
            for selected in [None, Some(0), Some(3), Some(4)] {
                for manual in [None, Some(0), Some(1), Some(3), Some(4)] {
                    for rotate in [true, false] {
                        let mut order = qwen(&ready, selected, manual, rotate);
                        order.sort_unstable();
                        assert_eq!(order, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn unavailable_manual_selection_preserves_the_rotation() {
        let ready = [true, false, true, true];
        assert_eq!(qwen(&ready, Some(2), Some(1), true), [3, 0, 2]);
        assert_eq!(qwen(&ready, Some(3), None, true), [0, 2, 3]);
        assert_eq!(qwen(&ready, Some(3), Some(2), true), [2, 3, 0]);
        assert_eq!(qwen(&ready, Some(2), None, false), [2, 3, 0]);
        assert!(qwen(&[], None, None, false).is_empty());
    }
    #[test]
    fn honors_credit_weight_and_concurrent_load() {
        let rows = [(None, 0), (Some(16.), 1)];
        assert_eq!(buddy(&rows, Mode::Weighted, 0, 0.3), Some(0));
        assert_eq!(buddy(&rows, Mode::Weighted, 0, 0.4), Some(1));
        assert_eq!(buddy(&rows, Mode::Sequential, 3, 0.4), Some(0));
        assert_eq!(buddy(&rows, Mode::RoundRobin, 3, 0.4), Some(1));
    }
}
