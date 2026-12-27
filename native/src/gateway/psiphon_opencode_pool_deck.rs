//! Pure, unit-testable domain helpers for Psiphon OpenCode Auto-Pool:
//! shuffled full-catalog region deck, IPv4 `/24` subnet normalization, exponential
//! backoff state, dynamic probe-model selection, structured probe outcomes,
//! and display names for standard Psiphon region codes.
use super::RegionSpec;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::Ipv4Addr;

pub(super) const PREFERRED_PROBE_MODEL: &str = "deepseek-v4.1-flash-free";
pub(super) const BACKOFF_STEPS_MS: &[u64] = &[30_000, 120_000, 300_000, 600_000];

pub(super) fn country_name(code: &str) -> &'static str {
    match code {
        "AE" => "United Arab Emirates",
        "AR" => "Argentina",
        "AT" => "Austria",
        "AU" => "Australia",
        "BE" => "Belgium",
        "BG" => "Bulgaria",
        "BR" => "Brazil",
        "CA" => "Canada",
        "CH" => "Switzerland",
        "CL" => "Chile",
        "CO" => "Colombia",
        "CZ" => "Czechia",
        "DE" => "Germany",
        "DK" => "Denmark",
        "EE" => "Estonia",
        "ES" => "Spain",
        "FI" => "Finland",
        "FR" => "France",
        "GB" => "United Kingdom",
        "GR" => "Greece",
        "HK" => "Hong Kong",
        "HR" => "Croatia",
        "HU" => "Hungary",
        "ID" => "Indonesia",
        "IE" => "Ireland",
        "IL" => "Israel",
        "IN" => "India",
        "IS" => "Iceland",
        "IT" => "Italy",
        "JP" => "Japan",
        "KR" => "South Korea",
        "LT" => "Lithuania",
        "LU" => "Luxembourg",
        "LV" => "Latvia",
        "MD" => "Moldova",
        "MX" => "Mexico",
        "MY" => "Malaysia",
        "NL" => "Netherlands",
        "NO" => "Norway",
        "NZ" => "New Zealand",
        "PH" => "Philippines",
        "PL" => "Poland",
        "PT" => "Portugal",
        "RO" => "Romania",
        "RS" => "Serbia",
        "SE" => "Sweden",
        "SG" => "Singapore",
        "SI" => "Slovenia",
        "SK" => "Slovakia",
        "TH" => "Thailand",
        "TR" => "Türkiye",
        "TW" => "Taiwan",
        "UA" => "Ukraine",
        "US" => "United States",
        "VN" => "Vietnam",
        "ZA" => "South Africa",
        _ => "",
    }
}

pub(super) fn shuffle_in_place<T>(items: &mut [T]) {
    let rng = SystemRandom::new();
    for i in (1..items.len()).rev() {
        let mut buf = [0u8; 8];
        let _ = rng.fill(&mut buf);
        let j = (u64::from_le_bytes(buf) as usize) % (i + 1);
        items.swap(i, j);
    }
}

/// Extracts the IPv4 `/24` prefix (`a.b.c`) from an IP string, or `None` for non-IPv4/empty.
pub(super) fn subnet_24(ip: &str) -> Option<String> {
    let addr: Ipv4Addr = ip.trim().parse().ok()?;
    let [a, b, c, _] = addr.octets();
    Some(format!("{a}.{b}.{c}"))
}

/// Circular shuffled deck over the full Psiphon region catalog.
/// Guarantees every unchosen region gets its turn fairly before any region repeats.
#[derive(Debug, Clone)]
pub(super) struct RegionDeck {
    catalog: Vec<RegionSpec>,
    queue: VecDeque<RegionSpec>,
    round: u32,
    tried_this_round: HashSet<String>,
}

impl RegionDeck {
    pub(super) fn new(mut catalog: Vec<RegionSpec>) -> Self {
        shuffle_in_place(&mut catalog);
        let queue = catalog.iter().cloned().collect();
        Self {
            catalog,
            queue,
            round: 1,
            tried_this_round: HashSet::new(),
        }
    }

    pub(super) fn draw_initial(&mut self, count: usize) -> Vec<RegionSpec> {
        let mut picked = Vec::with_capacity(count.min(self.queue.len()));
        while picked.len() < count {
            let Some(spec) = self.queue.pop_front() else {
                break;
            };
            self.tried_this_round.insert(spec.id.clone());
            picked.push(spec);
        }
        picked
    }

    /// Draws the next eligible region not in `in_use` and not cooled down in `burned_regions`.
    /// When the current queue runs out, wraps into a new shuffled round and returns `wrapped = true`.
    pub(super) fn draw_next(
        &mut self,
        in_use: &HashSet<String>,
        burned_regions: &HashMap<String, u64>,
        now: u64,
    ) -> (Option<RegionSpec>, bool) {
        if self.catalog.is_empty() {
            return (None, false);
        }
        if let Some(spec) = self.pop_eligible(in_use, burned_regions, now) {
            self.tried_this_round.insert(spec.id.clone());
            return (Some(spec), false);
        }
        // Exhausted current round: reshuffle full catalog for next round.
        self.round = self.round.saturating_add(1);
        self.tried_this_round.clear();
        let mut reshuffled = self.catalog.clone();
        shuffle_in_place(&mut reshuffled);
        self.queue = reshuffled.into_iter().collect();

        if let Some(spec) = self.pop_eligible(in_use, burned_regions, now) {
            self.tried_this_round.insert(spec.id.clone());
            return (Some(spec), true);
        }
        // All non-in-use regions are currently on cooldown; fall back to any not in use.
        let mut fallback = None;
        let len = self.queue.len();
        for _ in 0..len {
            if let Some(spec) = self.queue.pop_front() {
                if !in_use.contains(&spec.id) {
                    fallback = Some(spec);
                    break;
                }
                self.queue.push_back(spec);
            }
        }
        if let Some(ref spec) = fallback {
            self.tried_this_round.insert(spec.id.clone());
        }
        (fallback, true)
    }

    fn pop_eligible(
        &mut self,
        in_use: &HashSet<String>,
        burned_regions: &HashMap<String, u64>,
        now: u64,
    ) -> Option<RegionSpec> {
        let len = self.queue.len();
        let mut skipped = VecDeque::new();
        let mut found = None;
        for _ in 0..len {
            let Some(spec) = self.queue.pop_front() else {
                break;
            };
            let used = in_use.contains(&spec.id);
            let burned = burned_regions
                .get(&spec.id)
                .is_some_and(|&until| until > now);
            if !used && !burned {
                found = Some(spec);
                break;
            }
            if !used {
                skipped.push_back(spec);
            }
        }
        self.queue.extend(skipped);
        found
    }

    pub(super) fn total_catalog(&self) -> usize {
        self.catalog.len()
    }

    pub(super) fn tried_count(&self) -> usize {
        self.tried_this_round.len()
    }

    pub(super) fn round(&self) -> u32 {
        self.round
    }

    pub(super) fn remaining(&self) -> usize {
        self.queue.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.catalog.is_empty()
    }
}

/// Exponential backoff state for global OpenCode degradation or full-catalog exhaustion.
#[derive(Debug, Clone, Default)]
pub(super) struct BackoffState {
    pub(super) step: usize,
    pub(super) until_ms: u64,
    pub(super) reason: String,
    pub(super) global_outage: bool,
}

impl BackoffState {
    pub(super) fn trigger(&mut self, reason: String, global_outage: bool, now: u64) -> u64 {
        let delay = BACKOFF_STEPS_MS[self.step.min(BACKOFF_STEPS_MS.len() - 1)];
        self.until_ms = now.saturating_add(delay);
        self.step = (self.step + 1).min(BACKOFF_STEPS_MS.len() - 1);
        self.reason = reason;
        self.global_outage = global_outage;
        delay
    }

    pub(super) fn reset(&mut self) {
        self.step = 0;
        self.until_ms = 0;
        self.reason.clear();
        self.global_outage = false;
    }

    pub(super) fn is_active(&self, now: u64) -> bool {
        self.until_ms > now
    }

    pub(super) fn remaining_ms(&self, now: u64) -> u64 {
        self.until_ms.saturating_sub(now)
    }
}

/// Picks a probe model from the bridge's active free models, preferring `deepseek-v4.1-flash-free`.
pub(super) fn pick_probe_model(active_free_models: &[String], avoid: &[String]) -> String {
    let is_avoided = |id: &str| avoid.iter().any(|a| a.eq_ignore_ascii_case(id));
    if active_free_models
        .iter()
        .any(|m| m.eq_ignore_ascii_case(PREFERRED_PROBE_MODEL))
        && !is_avoided(PREFERRED_PROBE_MODEL)
    {
        return PREFERRED_PROBE_MODEL.to_owned();
    }
    if let Some(found) = active_free_models.iter().find(|m| !is_avoided(m)) {
        return found.clone();
    }
    if !is_avoided(PREFERRED_PROBE_MODEL) {
        return PREFERRED_PROBE_MODEL.to_owned();
    }
    active_free_models
        .first()
        .cloned()
        .unwrap_or_else(|| PREFERRED_PROBE_MODEL.to_owned())
}

/// Picks an alternate active free model that differs from `primary` (case-insensitive).
pub(super) fn pick_alternate_model(active_free_models: &[String], primary: &str) -> Option<String> {
    active_free_models
        .iter()
        .find(|m| !m.eq_ignore_ascii_case(primary))
        .cloned()
}

/// Structured result of probing a connected Psiphon tunnel on OpenCode Free.
#[derive(Debug, Clone)]
pub(super) enum ProbeOutcome {
    Ok { latency_ms: u64 },
    IpLimit { note: String },
    ModelNotFound { note: String },
    Transient { status: u16, note: String },
}

/// Returns true only when an initial wave has at least 4 results and every single
/// one is a `Transient` failure (real outage/transport/5xx), never on 429 `IpLimit`s.
pub(super) fn should_backoff_on_initial_zero(outcomes: &[ProbeOutcome]) -> bool {
    outcomes.len() >= 4
        && outcomes
            .iter()
            .all(|o| matches!(o, ProbeOutcome::Transient { .. }))
}

/// Summarizes failed probe outcomes into up to 3 concise, deterministic count buckets
/// (descending count, then label), e.g. `"12× 429 limit"` or `"3× 429 limit, 2× Timeout"`.
pub(super) fn summarize_failures<'a, I: IntoIterator<Item = &'a ProbeOutcome>>(
    outcomes: I,
) -> String {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for outcome in outcomes {
        let label = match outcome {
            ProbeOutcome::Ok { .. } => continue,
            ProbeOutcome::IpLimit { .. } => "429 limit".to_owned(),
            ProbeOutcome::ModelNotFound { .. } => "model unavailable".to_owned(),
            ProbeOutcome::Transient { status, note } => {
                if *status == 0 || *status == 200 {
                    let trimmed = note.trim();
                    if trimmed.is_empty() {
                        format!("HTTP {status}")
                    } else {
                        trimmed.to_owned()
                    }
                } else {
                    format!("HTTP {status}")
                }
            }
        };
        *counts.entry(label).or_insert(0) += 1;
    }
    if counts.is_empty() {
        return String::new();
    }
    let mut buckets: Vec<(usize, String)> =
        counts.into_iter().map(|(label, n)| (n, label)).collect();
    buckets.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    buckets
        .into_iter()
        .take(3)
        .map(|(n, label)| format!("{n}× {label}"))
        .collect::<Vec<_>>()
        .join(", ")
}
