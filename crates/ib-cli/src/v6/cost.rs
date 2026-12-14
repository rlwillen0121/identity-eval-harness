//! Offline retail estimate for recorded v6 attempts. Reads saved ledgers and a frozen pricing
//! table in the historical pricing format; never contacts a provider. An estimate is
//! not a provider invoice and never affects a score or a rank.
use super::super::paths::resolve;
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
mod pricing;
use pricing::{LoadedPricingV52, PricingRatesV52, load_pricing_v52};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const MAX_LEDGER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ATTEMPTS: usize = 4096;
const SEARCH_DEPTH: usize = 3;

/// How the estimate treats counters a transport does not report. These follow the v5.3
/// conventions (`docs/RUST.md`, Pricing) narrowed to SPEC-v6 §8: a missing split is priced only
/// where the rates it would separate are equal, and otherwise leaves the request unpriced and the
/// estimate null with a stated reason. Each assumption applied is counted in `assumptions`.
const CONVENTIONS: [&str; 8] = [
    "token-only estimate at the table's standard rates; excludes cache storage and plan pricing",
    "cache writes are priced at the row's cache-write rate; writes the response records as one-hour cache writes are priced at the row's cache_write_1h_micros_per_million, and leave the estimate null when the row has no such rate",
    "an unreported cache-read or cache-write count is priced as uncached input only when its rate equals the uncached-input rate; otherwise the request is unpriced and the estimate null",
    "a cache-write count missing from the normalized receipt is taken from the transport's own raw usage counter when that counter was reported",
    "an unreported reasoning count is priced with the output only when the reasoning and output rates are equal; otherwise the request is unpriced and the estimate null",
    "an output count reported with reasoning but without a total is taken to include reasoning",
    "a request rejected before inference is not billed; any other request without usable counts leaves the estimate null",
    "a failed attempt retried after a provider stream fault is billed like a request; one without usable counts leaves the estimate null",
];

#[derive(Debug, Args)]
pub struct CostArgs {
    /// Attempt directories, or directories that contain them (searched three levels deep).
    #[arg(long, required = true, num_args = 1..)]
    pub runs: Vec<PathBuf>,
    /// Frozen pricing table in the historical pricing format.
    #[arg(long)]
    pub pricing: PathBuf,
    /// Price a recorded model id under another table row, as RECORDED=ROW. Repeatable.
    #[arg(long, value_name = "RECORDED=ROW")]
    pub price_as: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tokens {
    uncached_input: u64,
    cache_read: u64,
    /// All cache writes, of which `cache_write_1h` were recorded as one-hour writes.
    cache_write: u64,
    cache_write_1h: u64,
    output: u64,
    reasoning: u64,
}

impl Tokens {
    fn add(&mut self, other: &Tokens) {
        self.uncached_input = self.uncached_input.saturating_add(other.uncached_input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.output = self.output.saturating_add(other.output);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
    }
    fn json(&self) -> Value {
        json!({"uncached_input":self.uncached_input,"cache_read":self.cache_read,
            "cache_write":self.cache_write,"cache_write_1h":self.cache_write_1h,
            "output":self.output,"reasoning":self.reasoning})
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Assumptions {
    output_assumed_inclusive_requests: usize,
    ambiguous_reasoning_tokens: u64,
    cache_read_unreported_requests: usize,
    cache_write_unreported_requests: usize,
    cache_write_from_raw_counter_requests: usize,
    reasoning_unreported_requests: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct AttemptCost {
    /// Reservations that may have reached inference.
    requests: usize,
    priced_requests: usize,
    unbilled_pre_inference_requests: usize,
    /// Failed attempts before a retry (provider stream faults), and those of them priced.
    retried_fault_attempts: usize,
    priced_retried_fault_attempts: usize,
    tokens: Tokens,
    priced_subtotal_micros: u64,
    assumptions: Assumptions,
    /// Requests and retried attempts left unpriced, by reason.
    unpriced: BTreeMap<&'static str, usize>,
}

impl AttemptCost {
    fn total_micros(&self) -> Option<u64> {
        (self.priced_requests == self.requests
            && self.priced_retried_fault_attempts == self.retried_fault_attempts)
            .then_some(self.priced_subtotal_micros)
    }
}

fn usd(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// One table row's rates. `cache_write_1h` is the row's optional
/// `cache_write_1h_micros_per_million`: the rate of the one-hour cache-write class, which a table
/// states separately from the row's (five-minute) `cache_write_micros_per_million`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowRates {
    base: PricingRatesV52,
    cache_write_1h: Option<i64>,
}

/// The rates of `row`, or `None` when the table has no such row. The one-hour class is read from
/// the frozen table bytes, since the shared loader keeps a single cache-write rate per row.
pub(super) fn row_rates(pricing: &LoadedPricingV52, row: &str) -> Result<Option<RowRates>> {
    let Some(base) = pricing.rates_for_model(row) else {
        return Ok(None);
    };
    let cache_write_1h = match &pricing.artifact {
        pricing::PricingArtifactV52::Table { .. } => {
            let table: Value =
                serde_json::from_slice(&pricing.raw_bytes).context("pricing JSON is invalid")?;
            match &table["models"][row]["cache_write_1h_micros_per_million"] {
                Value::Null => None,
                value => Some(
                    value
                        .as_i64()
                        .filter(|rate| *rate >= 0)
                        .with_context(|| {
                            format!("pricing table model '{row}' cache_write_1h_micros_per_million must be a non-negative integer")
                        })?,
                ),
            }
        }
        _ => None,
    };
    Ok(Some(RowRates {
        base,
        cache_write_1h,
    }))
}

impl RowRates {
    /// SPEC-v6 §8: Σ bucket × rate over disjoint buckets, rounded half up to whole micros.
    fn micros(&self, tokens: &Tokens) -> u64 {
        let rate = |micros: i64| micros.max(0) as u128;
        let base = &self.base;
        let five_minute = tokens.cache_write - tokens.cache_write_1h;
        let sum = [
            (
                tokens.uncached_input,
                base.uncached_input_micros_per_million,
            ),
            (tokens.cache_read, base.cached_input_micros_per_million),
            (
                five_minute,
                base.cache_write_micros_per_million.unwrap_or_default(),
            ),
            (
                tokens.cache_write_1h,
                self.cache_write_1h.unwrap_or_default(),
            ),
            (
                tokens.output - tokens.reasoning,
                base.output_micros_per_million,
            ),
            (tokens.reasoning, base.reasoning_micros_per_million),
        ]
        .into_iter()
        .fold(0u128, |sum, (count, micros)| {
            sum.saturating_add((count as u128).saturating_mul(rate(micros)))
        });
        u64::try_from(sum.saturating_add(500_000) / 1_000_000).unwrap_or(u64::MAX)
    }
}

/// The transport's own usage counters as the receipt retained them, when it retained one turn.
fn raw_usage(response: &Value) -> &Value {
    &response["raw_envelope"]["response"]["raw"]["raw_usage"]
}

/// Disjoint token counts for one recorded response, or why the response cannot be priced: a
/// count the estimate needs is missing, its split is unknown and the rates it separates differ
/// (SPEC-v6 §8), or the reported counts overlap impossibly.
fn request_tokens(
    response: &Value,
    rates: &RowRates,
    assumptions: &mut Assumptions,
) -> std::result::Result<Tokens, &'static str> {
    let base = &rates.base;
    let usage = &response["usage"];
    let count = |name: &str| usage[name].as_u64();
    let input = count("input_tokens").ok_or("input_count_missing")?;
    let uncached_rate = base.uncached_input_micros_per_million;
    let read = match count("cache_read_tokens") {
        Some(read) => read,
        None if base.cached_input_micros_per_million == uncached_rate => {
            assumptions.cache_read_unreported_requests += 1;
            0
        }
        None => return Err("cache_read_split_unknown_and_rates_differ"),
    };
    let raw = raw_usage(response);
    let write = match count("cache_write_tokens") {
        Some(write) => write,
        None => match raw["cache_write_input_tokens"].as_u64() {
            Some(write) => {
                assumptions.cache_write_from_raw_counter_requests += 1;
                write
            }
            None if base.cache_write_micros_per_million == Some(uncached_rate)
                && rates
                    .cache_write_1h
                    .is_none_or(|rate| rate == uncached_rate) =>
            {
                assumptions.cache_write_unreported_requests += 1;
                0
            }
            None => return Err("cache_write_split_unknown_and_rates_differ"),
        },
    };
    let uncached_input = input
        .checked_sub(read)
        .and_then(|rest| rest.checked_sub(write))
        .ok_or("overlapping_input_counts")?;
    // A recorded duration split prices each class at its own rate.
    let durations = &raw["cache_creation"];
    let cache_write_1h = if durations.is_object() {
        let class = |name: &str| match &durations[name] {
            Value::Null => Ok(0),
            value => value.as_u64().ok_or("cache_write_duration_split_invalid"),
        };
        let (five_minute, one_hour) = (
            class("ephemeral_5m_input_tokens")?,
            class("ephemeral_1h_input_tokens")?,
        );
        if five_minute.checked_add(one_hour) != Some(write) {
            return Err("cache_write_duration_split_does_not_reconcile");
        }
        if one_hour > 0 && rates.cache_write_1h.is_none() {
            return Err("cache_write_1h_rate_not_in_table");
        }
        one_hour
    } else {
        0
    };
    let normalization = &response["raw_envelope"]["v6_usage_normalization"];
    let (output, assumed) = match count("output_tokens") {
        Some(output) => (output, false),
        None => {
            let no_total = normalization["output_semantics"] == "ambiguous"
                && normalization["raw_total_tokens"].is_null();
            (
                normalization["raw_output_tokens"]
                    .as_u64()
                    .filter(|_| no_total)
                    .ok_or("output_count_missing")?,
                true,
            )
        }
    };
    let reasoning = match count("reasoning_tokens") {
        Some(reasoning) if reasoning <= output => reasoning,
        Some(_) => return Err("reasoning_exceeds_output"),
        None if base.reasoning_micros_per_million == base.output_micros_per_million => {
            assumptions.reasoning_unreported_requests += 1;
            0
        }
        None => return Err("reasoning_split_unknown_and_rates_differ"),
    };
    if assumed {
        assumptions.output_assumed_inclusive_requests += 1;
        assumptions.ambiguous_reasoning_tokens = assumptions
            .ambiguous_reasoning_tokens
            .saturating_add(normalization["raw_reasoning_tokens"].as_u64().unwrap_or(0));
    }
    Ok(Tokens {
        uncached_input,
        cache_read: read,
        cache_write: write,
        cache_write_1h,
        output,
        reasoning,
    })
}

fn price_ledger(ledger: &str, rates: &RowRates) -> Result<AttemptCost> {
    let mut reservations = BTreeSet::new();
    // Keyed by reservation and attempt: each attempt of a retried reservation is its own call.
    let mut responses: BTreeMap<(String, u64), Value> = BTreeMap::new();
    let mut pre_inference = BTreeSet::new();
    for line in ledger.lines().filter(|line| !line.trim().is_empty()) {
        let entry: Value = serde_json::from_str(line).context("invalid ledger line")?;
        let id = |pointer: &str| entry.pointer(pointer).and_then(Value::as_str);
        match entry["event"].as_str() {
            Some("reservation" | "retry_reservation") => {
                reservations.insert(id("/reservation/id").context("reservation id")?.to_owned());
            }
            Some("raw_response") => {
                let key = id("/reservation/id").context("response reservation id")?;
                let attempt = entry["reservation"]["attempt"].as_u64().unwrap_or(1);
                let response = entry["response"].clone();
                if let Some(prior) = responses.insert((key.to_owned(), attempt), response) {
                    ensure!(
                        prior["usage"] == entry["response"]["usage"],
                        "conflicting usage receipt"
                    );
                }
            }
            Some("classification")
                if entry.pointer("/outcome/outcome").and_then(Value::as_str)
                    == Some("retryable_pre_inference") =>
            {
                pre_inference.insert(id("/reservation_id").context("classified id")?.to_owned());
            }
            _ => {}
        }
    }
    ensure!(
        responses.keys().all(|(id, _)| reservations.contains(id)),
        "response without a reservation"
    );
    let mut cost = AttemptCost::default();
    for id in &reservations {
        if pre_inference.contains(id) {
            cost.unbilled_pre_inference_requests += 1;
            continue;
        }
        cost.requests += 1;
        let attempts: Vec<&Value> = responses
            .range((id.clone(), 0)..=(id.clone(), u64::MAX))
            .map(|(_, response)| response)
            .collect();
        // Every attempt but the last failed on a provider stream fault and was retried.
        let earlier = attempts.len().saturating_sub(1);
        cost.retried_fault_attempts += earlier;
        if attempts.is_empty() {
            *cost.unpriced.entry("no_recorded_response").or_default() += 1;
        }
        for (index, response) in attempts.into_iter().enumerate() {
            let mut assumptions = cost.assumptions;
            let tokens = match request_tokens(response, rates, &mut assumptions) {
                Ok(tokens) => tokens,
                Err(reason) => {
                    *cost.unpriced.entry(reason).or_default() += 1;
                    continue;
                }
            };
            cost.assumptions = assumptions;
            if index < earlier {
                cost.priced_retried_fault_attempts += 1;
            } else {
                cost.priced_requests += 1;
            }
            cost.tokens.add(&tokens);
            cost.priced_subtotal_micros = cost
                .priced_subtotal_micros
                .saturating_add(rates.micros(&tokens));
        }
    }
    Ok(cost)
}

fn read_ledger(dir: &Path) -> Result<String> {
    let path = dir.join("ledger.jsonl");
    ensure!(
        fs::metadata(&path)?.len() <= MAX_LEDGER_BYTES,
        "ledger exceeds 256 MiB"
    );
    Ok(fs::read_to_string(path)?)
}

fn cost_json(cost: &AttemptCost) -> Value {
    json!({
        "requests":cost.requests,
        "priced_requests":cost.priced_requests,
        "unbilled_pre_inference_requests":cost.unbilled_pre_inference_requests,
        "provider_fault_retried_attempts":cost.retried_fault_attempts,
        "provider_fault_retried_attempts_priced":cost.priced_retried_fault_attempts,
        "tokens":cost.tokens.json(),
        "estimated_cost_usd_micros":cost.total_micros(),
        "estimated_cost_usd":cost.total_micros().map(usd),
        "priced_subtotal_usd_micros":cost.priced_subtotal_micros,
        "assumptions":{
            "output_assumed_inclusive_requests":cost.assumptions.output_assumed_inclusive_requests,
            "ambiguous_reasoning_tokens":cost.assumptions.ambiguous_reasoning_tokens,
            "cache_read_unreported_requests":cost.assumptions.cache_read_unreported_requests,
            "cache_write_unreported_requests":cost.assumptions.cache_write_unreported_requests,
            "cache_write_from_raw_counter_requests":cost.assumptions.cache_write_from_raw_counter_requests,
            "reasoning_unreported_requests":cost.assumptions.reasoning_unreported_requests,
        },
        "unpriced_requests_by_reason":cost.unpriced,
    })
}

/// Load the table and fail before any dispatch when it has no row for `model`.
pub(super) fn load_for_model(path: &Path, model: &str) -> Result<LoadedPricingV52> {
    let pricing = load_pricing_v52(path)?;
    ensure!(
        pricing.rates_for_model(model).is_some(),
        "pricing table has no row for model '{model}'"
    );
    Ok(pricing)
}

/// The `usage` block `v6 run --pricing` adds to its printed summary.
pub(super) fn attempt_usage(dir: &Path, pricing: &LoadedPricingV52, model: &str) -> Result<Value> {
    let rates = row_rates(pricing, model)?.context("pricing table has no row for the model")?;
    let mut usage = cost_json(&price_ledger(&read_ledger(dir)?, &rates)?);
    usage["pricing_sha256"] = json!(pricing.sha256);
    usage["pricing_as_of"] = json!(pricing.as_of());
    usage["basis"] = json!("retail estimate from recorded token counts; not a provider invoice");
    Ok(usage)
}

fn is_attempt(dir: &Path) -> bool {
    dir.join("run.json").is_file() && dir.join("ledger.jsonl").is_file()
}

fn find_attempts(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
    if is_attempt(dir) {
        ensure!(found.len() < MAX_ATTEMPTS, "more than 4096 attempts");
        found.push(dir.to_path_buf());
        return Ok(());
    }
    if depth == 0 {
        return Ok(());
    }
    let mut children = fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    children.sort();
    for child in children {
        find_attempts(&child, depth - 1, found)?;
    }
    Ok(())
}

#[derive(Default)]
struct ModelTotal {
    attempts: usize,
    fully_priced_attempts: usize,
    requests: usize,
    priced_requests: usize,
    tokens: Tokens,
    priced_subtotal_micros: u64,
    clean_solves: usize,
    scored_attempts: usize,
    unpriced: BTreeMap<&'static str, usize>,
}

pub fn execute(root: &Path, args: CostArgs) -> Result<(Value, u8)> {
    let pricing = load_pricing_v52(&resolve(root, &args.pricing))?;
    let mut aliases = BTreeMap::new();
    for pair in &args.price_as {
        let (recorded, row) = pair
            .split_once('=')
            .filter(|(recorded, row)| !recorded.is_empty() && !row.is_empty())
            .context("--price-as takes RECORDED=ROW")?;
        ensure!(
            pricing.rates_for_model(row).is_some(),
            "pricing table has no row for model '{row}'"
        );
        aliases.insert(recorded.to_owned(), row.to_owned());
    }
    let mut dirs = Vec::new();
    for supplied in &args.runs {
        let before = dirs.len();
        find_attempts(&resolve(root, supplied), SEARCH_DEPTH, &mut dirs)?;
        ensure!(
            dirs.len() > before,
            "no recorded attempt under {}",
            supplied.display()
        );
    }
    let mut attempts = Vec::new();
    let mut totals: BTreeMap<(String, String, String), ModelTotal> = BTreeMap::new();
    for dir in &dirs {
        let run: Value = serde_json::from_slice(&fs::read(dir.join("run.json"))?)
            .with_context(|| format!("invalid run.json in {}", dir.display()))?;
        let adapter = &run["adapter"];
        let Some(model) = adapter["model"].as_str() else {
            attempts.push(
                json!({"run_dir":dir,"company":run["company"],"model_id":null,
                "unpriced_reason":"no model adapter recorded"}),
            );
            continue;
        };
        let row = aliases.get(model).map_or(model, String::as_str);
        let Some(rates) = row_rates(&pricing, row)? else {
            bail!(
                "pricing table has no row for model '{row}' ({})",
                dir.display()
            );
        };
        let cost = price_ledger(&read_ledger(dir)?, &rates)
            .with_context(|| format!("cannot price {}", dir.display()))?;
        let route = [adapter["provider"].as_str(), adapter["cli"].as_str()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(":");
        let summary: Value = fs::read(dir.join("summary.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let clean = summary["score"]["clean"].as_bool();
        let total = totals
            .entry((model.to_owned(), row.to_owned(), route.clone()))
            .or_default();
        total.attempts += 1;
        total.fully_priced_attempts += usize::from(cost.total_micros().is_some());
        total.requests += cost.requests;
        total.priced_requests += cost.priced_requests;
        total.tokens.add(&cost.tokens);
        total.priced_subtotal_micros = total
            .priced_subtotal_micros
            .saturating_add(cost.priced_subtotal_micros);
        for (reason, count) in &cost.unpriced {
            *total.unpriced.entry(reason).or_default() += count;
        }
        total.scored_attempts += usize::from(clean.is_some());
        total.clean_solves += usize::from(clean == Some(true));
        let mut attempt = cost_json(&cost);
        attempt["run_dir"] = json!(dir);
        attempt["company"] = run["company"].clone();
        attempt["model_id"] = json!(model);
        attempt["priced_as"] = json!(row);
        attempt["route"] = json!(route);
        attempt["effort"] = adapter["effort"].clone();
        attempt["termination"] = summary["termination"].clone();
        attempt["turns"] = summary["turns"].clone();
        attempt["clean"] = json!(clean);
        attempt["tenths"] = summary["score"]["tenths"].clone();
        attempts.push(attempt);
    }
    let models = totals
        .iter()
        .map(|((model, row, route), total)| {
            let complete = total.fully_priced_attempts == total.attempts;
            let estimate = complete.then_some(total.priced_subtotal_micros);
            json!({
                "model_id":model,"priced_as":row,"route":route,
                "source_url":pricing.source_url_for_model(row),
                "attempts":total.attempts,"fully_priced_attempts":total.fully_priced_attempts,
                "requests":total.requests,"priced_requests":total.priced_requests,
                "tokens":total.tokens.json(),
                "estimated_cost_usd_micros":estimate,
                "estimated_cost_usd":estimate.map(usd),
                "priced_subtotal_usd_micros":total.priced_subtotal_micros,
                "unpriced_requests_by_reason":total.unpriced,
                "mean_cost_per_attempt_usd":estimate.map(|micros| usd(micros) / total.attempts as f64),
                "scored_attempts":total.scored_attempts,"clean_solves":total.clean_solves,
                "cost_per_clean_solve_usd":estimate.filter(|_| total.clean_solves > 0)
                    .map(|micros| usd(micros) / total.clean_solves as f64),
            })
        })
        .collect::<Vec<_>>();
    Ok((
        json!({
            "basis":"retail estimate from recorded token counts at a frozen pricing table; not a provider invoice; never affects score or rank",
            "pricing_sha256":pricing.sha256,
            "pricing_as_of":pricing.as_of(),
            "conventions":CONVENTIONS,
            "models":models,
            "attempts":attempts,
        }),
        0,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = r#"{"schema":"identitybench-v52-pricing-table-v1","as_of":"2026-11-27","models":{
        "fixture-a":{"uncached_input_micros_per_million":8000000,"cached_input_micros_per_million":400000,
            "cache_write_micros_per_million":10000000,"output_micros_per_million":40000000,
            "reasoning_micros_per_million":40000000,"source_url":"https://example.invalid/a"},
        "fixture-b":{"uncached_input_micros_per_million":4000000,"cached_input_micros_per_million":200000,
            "cache_write_micros_per_million":5000000,"output_micros_per_million":20000000,
            "reasoning_micros_per_million":20000000,"source_url":"https://example.invalid/b"},
        "fixture-claude":{"uncached_input_micros_per_million":4000000,"cached_input_micros_per_million":200000,
            "cache_write_micros_per_million":5000000,"cache_write_1h_micros_per_million":8000000,
            "output_micros_per_million":20000000,"reasoning_micros_per_million":20000000,
            "source_url":"https://example.invalid/c"},
        "fixture-split-rates":{"uncached_input_micros_per_million":4000000,"cached_input_micros_per_million":4000000,
            "cache_write_micros_per_million":4000000,"output_micros_per_million":20000000,
            "reasoning_micros_per_million":30000000,"source_url":"https://example.invalid/d"},
        "fixture-spec-vector":{"uncached_input_micros_per_million":2000000,"cache_write_micros_per_million":3000000,
            "cached_input_micros_per_million":1000000,"output_micros_per_million":4000000,
            "reasoning_micros_per_million":5000000,"source_url":"https://example.invalid/e"}}}"#;

    fn reservation(id: &str) -> Value {
        json!({"event":"reservation","reservation":{"id":id}})
    }
    fn response(id: &str, usage: Value, normalization: Value) -> Value {
        json!({"event":"raw_response","reservation":{"id":id},
            "response":{"usage":usage,"raw_envelope":{"v6_usage_normalization":normalization}}})
    }
    /// A response whose envelope also retains the transport's own raw usage counters.
    fn raw_response(id: &str, usage: Value, normalization: Value, raw_usage: Value) -> Value {
        let mut row = response(id, usage, normalization);
        row["response"]["raw_envelope"]["response"] = json!({"raw":{"raw_usage":raw_usage}});
        row
    }
    fn classified(id: &str, outcome: &str) -> Value {
        json!({"event":"classification","reservation_id":id,"outcome":{"outcome":outcome}})
    }
    fn attempt(root: &Path, name: &str, model: &str, entries: &[Value], clean: Option<bool>) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("run.json"),
            json!({"company":name,"adapter":{"model":model,"provider":"native_cli","cli":"codex_cli","effort":"medium"}})
                .to_string(),
        )
        .unwrap();
        let ledger = entries
            .iter()
            .map(|entry| entry.to_string() + "\n")
            .collect::<String>();
        fs::write(dir.join("ledger.jsonl"), ledger).unwrap();
        if let Some(clean) = clean {
            fs::write(
                dir.join("summary.json"),
                json!({"termination":"activated","turns":2,"score":{"clean":clean,"tenths":if clean {10} else {-1}}})
                    .to_string(),
            )
            .unwrap();
        }
    }
    fn run(root: &Path, extra: &[&str]) -> Result<Value> {
        fs::write(root.join("table.json"), TABLE).unwrap();
        let price_as = extra.iter().map(|pair| pair.to_string()).collect();
        Ok(execute(
            root,
            CostArgs {
                runs: vec![PathBuf::from("runs")],
                pricing: PathBuf::from("table.json"),
                price_as,
            },
        )?
        .0)
    }

    #[test]
    fn prices_a_cli_ledger_under_the_frozen_table_conventions() {
        let directory = tempfile::tempdir().unwrap();
        let runs = directory.path().join("runs");
        // No normalized cache-write count but the CLI's own raw counter reports zero, and a second
        // response whose output arrived with reasoning but no total: both are priced by
        // convention and counted.
        attempt(
            &runs,
            "one",
            "fixture-a",
            &[
                reservation("r:1"),
                raw_response(
                    "r:1",
                    json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":null,"cache_read_tokens":500,"reasoning_tokens":0}),
                    json!({"output_semantics":"unchanged"}),
                    json!({"cache_write_input_tokens":0}),
                ),
                classified("r:1", "generation"),
                reservation("r:2"),
                raw_response(
                    "r:2",
                    json!({"input_tokens":2000,"output_tokens":null,"cache_write_tokens":null,"cache_read_tokens":1000,"reasoning_tokens":50}),
                    json!({"output_semantics":"ambiguous","raw_total_tokens":null,"raw_output_tokens":200,"raw_reasoning_tokens":50}),
                    json!({"cache_write_input_tokens":0}),
                ),
                classified("r:2", "generation"),
                reservation("r:3"),
                classified("r:3", "retryable_pre_inference"),
            ],
            Some(true),
        );
        // Every input token written to cache, as a headless Claude process reports it.
        attempt(
            &runs,
            "two",
            "fixture-b-high",
            &[
                reservation("s:1"),
                response(
                    "s:1",
                    json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":990,"cache_read_tokens":0,"reasoning_tokens":40}),
                    json!({"output_semantics":"inclusive"}),
                ),
            ],
            Some(false),
        );
        let report = run(directory.path(), &["fixture-b-high=fixture-b"]).unwrap();
        let one = &report["attempts"][0];
        assert_eq!(one["estimated_cost_usd_micros"], 24_600);
        assert_eq!(one["unpriced_requests_by_reason"], json!({}));
        assert_eq!(one["requests"], 2);
        assert_eq!(one["unbilled_pre_inference_requests"], 1);
        assert_eq!(
            one["tokens"],
            json!({"uncached_input":1500,"cache_read":1500,"cache_write":0,"cache_write_1h":0,"output":300,"reasoning":50})
        );
        assert_eq!(
            one["assumptions"],
            json!({"output_assumed_inclusive_requests":1,"ambiguous_reasoning_tokens":50,
                "cache_read_unreported_requests":0,"cache_write_unreported_requests":0,
                "cache_write_from_raw_counter_requests":2,"reasoning_unreported_requests":0})
        );
        let two = &report["attempts"][1];
        assert_eq!(two["estimated_cost_usd_micros"], 6_990);
        assert_eq!(two["priced_as"], "fixture-b");
        let models = report["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["cost_per_clean_solve_usd"], 0.0246);
        assert_eq!(models[1]["cost_per_clean_solve_usd"], Value::Null);
        assert_eq!(report["pricing_as_of"], "2026-11-27");
    }

    #[test]
    fn a_request_without_usable_counts_leaves_the_estimate_null() {
        let directory = tempfile::tempdir().unwrap();
        let priced = response(
            "r:1",
            json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":0,"cache_read_tokens":0,"reasoning_tokens":0}),
            Value::Null,
        );
        // A total that does not reconcile is not rescued by the inclusive-output convention,
        // and a reservation with no response at all has unknown billing.
        let unreconciled = response(
            "r:2",
            json!({"input_tokens":1000,"output_tokens":null,"cache_write_tokens":0,"cache_read_tokens":0,"reasoning_tokens":5}),
            json!({"output_semantics":"ambiguous","raw_total_tokens":1500,"raw_output_tokens":100,"raw_reasoning_tokens":5}),
        );
        attempt(
            &directory.path().join("runs"),
            "one",
            "fixture-a",
            &[
                reservation("r:1"),
                priced,
                reservation("r:2"),
                unreconciled,
                reservation("r:3"),
            ],
            None,
        );
        let report = run(directory.path(), &[]).unwrap();
        let one = &report["attempts"][0];
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(one["priced_requests"], 1);
        assert_eq!(one["requests"], 3);
        assert_eq!(one["priced_subtotal_usd_micros"], 12_000);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"output_count_missing":1,"no_recorded_response":1})
        );
        assert_eq!(report["models"][0]["estimated_cost_usd"], Value::Null);
        assert_eq!(report["models"][0]["fully_priced_attempts"], 0);
    }

    #[test]
    fn a_retried_provider_fault_attempt_is_priced() {
        let directory = tempfile::tempdir().unwrap();
        let usage = |output: u64| json!({"input_tokens":1000,"output_tokens":output,"cache_write_tokens":0,"cache_read_tokens":0,"reasoning_tokens":0});
        let at = |attempt: u64, usage: Value| {
            let mut row = response("r:1", usage, Value::Null);
            row["reservation"]["attempt"] = json!(attempt);
            row
        };
        let mut retry = reservation("r:1");
        retry["event"] = json!("retry_reservation");
        attempt(
            &directory.path().join("runs"),
            "one",
            "fixture-a",
            &[
                reservation("r:1"),
                at(1, usage(2)),
                classified("r:1", "retryable_provider_fault"),
                retry,
                at(2, usage(100)),
                classified("r:1", "generation"),
            ],
            None,
        );
        let report = run(directory.path(), &[]).unwrap();
        let one = &report["attempts"][0];
        assert_eq!(one["requests"], 1);
        assert_eq!(one["provider_fault_retried_attempts"], 1);
        assert_eq!(one["provider_fault_retried_attempts_priced"], 1);
        // 2000 input at $8/M and 102 output at $40/M.
        assert_eq!(one["estimated_cost_usd_micros"], 20_080);

        // A failed attempt without usable counts leaves the estimate null.
        attempt(
            &directory.path().join("runs"),
            "one",
            "fixture-a",
            &[reservation("r:1"), at(1, Value::Null), at(2, usage(100))],
            None,
        );
        let report = run(directory.path(), &[]).unwrap();
        assert_eq!(
            report["attempts"][0]["estimated_cost_usd_micros"],
            Value::Null
        );
        assert_eq!(
            report["attempts"][0]["provider_fault_retried_attempts_priced"],
            0
        );
    }

    #[test]
    fn refuses_a_missing_row_overlapping_counts_and_conflicting_receipts() {
        let directory = tempfile::tempdir().unwrap();
        let runs = directory.path().join("runs");
        attempt(&runs, "one", "unlisted-model", &[reservation("r:1")], None);
        let error = run(directory.path(), &[]).unwrap_err().to_string();
        assert!(
            error.contains("no row for model 'unlisted-model'"),
            "{error}"
        );
        assert!(run(directory.path(), &["unlisted-model=absent"]).is_err());

        let usage = |input: u64| json!({"input_tokens":input,"output_tokens":1,"cache_write_tokens":0,"cache_read_tokens":900,"reasoning_tokens":0});
        attempt(
            &runs,
            "one",
            "fixture-a",
            &[reservation("r:1"), response("r:1", usage(100), Value::Null)],
            None,
        );
        let report = run(directory.path(), &[]).unwrap();
        assert_eq!(report["attempts"][0]["priced_requests"], 0);

        attempt(
            &runs,
            "one",
            "fixture-a",
            &[
                reservation("r:1"),
                response("r:1", usage(1000), Value::Null),
                response("r:1", usage(2000), Value::Null),
            ],
            None,
        );
        let error = format!("{:#}", run(directory.path(), &[]).unwrap_err());
        assert!(error.contains("conflicting usage receipt"), "{error}");
    }

    fn single(root: &Path, model: &str, usage: Value, raw_usage: Option<Value>) -> Value {
        let normalization = json!({"output_semantics":"unchanged"});
        let row = match raw_usage {
            Some(raw) => raw_response("r:1", usage, normalization, raw),
            None => response("r:1", usage, normalization),
        };
        attempt(
            &root.join("runs"),
            "one",
            model,
            &[reservation("r:1"), row],
            None,
        );
        run(root, &[]).unwrap()["attempts"][0].clone()
    }

    #[test]
    fn an_unknown_split_is_null_when_rates_differ_and_priced_when_they_are_equal() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let usage = |write: Value, read: Value, reasoning: Value| {
            json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":write,
                "cache_read_tokens":read,"reasoning_tokens":reasoning})
        };
        // Unequal cache-write and uncached-input rates: no write count, no raw counter.
        let one = single(
            root,
            "fixture-a",
            usage(Value::Null, json!(0), json!(0)),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"cache_write_split_unknown_and_rates_differ":1})
        );
        // Unequal cache-read and uncached-input rates.
        let one = single(
            root,
            "fixture-a",
            usage(json!(0), Value::Null, json!(0)),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"cache_read_split_unknown_and_rates_differ":1})
        );
        // Unequal reasoning and output rates (the spec's own example).
        let one = single(
            root,
            "fixture-split-rates",
            usage(json!(0), json!(0), Value::Null),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"reasoning_split_unknown_and_rates_differ":1})
        );
        // Equal input rates: missing read and write counts are priced as uncached input.
        let one = single(
            root,
            "fixture-split-rates",
            usage(Value::Null, Value::Null, json!(40)),
            None,
        );
        // 1000 × $4 + 60 × $20 + 40 × $30 per million.
        assert_eq!(one["estimated_cost_usd_micros"], 6_400);
        assert_eq!(one["assumptions"]["cache_read_unreported_requests"], 1);
        assert_eq!(one["assumptions"]["cache_write_unreported_requests"], 1);
        // Equal output rates: a missing reasoning count prices the combined output once.
        let one = single(
            root,
            "fixture-a",
            usage(json!(0), json!(0), Value::Null),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], 12_000);
        assert_eq!(one["assumptions"]["reasoning_unreported_requests"], 1);
        // A known split is priced whatever the rates.
        let one = single(
            root,
            "fixture-a",
            usage(json!(100), json!(500), json!(30)),
            None,
        );
        // 400 × $8 + 500 × $0.4 + 100 × $10 + 100 × $40 per million.
        assert_eq!(one["estimated_cost_usd_micros"], 8_400);
        // Reasoning above the output it belongs to is an impossible overlap.
        let one = single(
            root,
            "fixture-a",
            usage(json!(0), json!(0), json!(101)),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"reasoning_exceeds_output":1})
        );
    }

    #[test]
    fn determinacy_matches_the_scoring_pricer() {
        use ib_v6::scoring::{RequestUsage, RetailRates, summarize_usage};
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let rates = |u: f64, cw: f64, cr: f64, v: f64, r: f64| RetailRates {
            currency: "USD".into(),
            effective_date: "2026-11-27".into(),
            artifact_sha256: "0".repeat(64),
            uncached_input: u,
            cache_write: [("standard".to_string(), cw)].into(),
            cache_read: cr,
            visible_output: v,
            reasoning_output: r,
        };
        let request =
            |write: Option<u64>, read: Option<u64>, reasoning: Option<u64>| RequestUsage {
                request_id: "r:1".into(),
                input_total: Some(1000),
                cache_writes: write.map(|count| [("standard".to_string(), count)].into()),
                cache_reads: read,
                output_total: Some(100),
                reasoning,
            };
        let fixture_a = rates(8.0, 10.0, 0.4, 40.0, 40.0);
        let split_rates = rates(4.0, 4.0, 4.0, 20.0, 30.0);
        for (model, table, write, read, reasoning) in [
            ("fixture-a", &fixture_a, None, Some(0), Some(0)),
            ("fixture-a", &fixture_a, Some(0), None, Some(0)),
            ("fixture-a", &fixture_a, Some(0), Some(0), None),
            ("fixture-a", &fixture_a, Some(100), Some(500), Some(30)),
            ("fixture-split-rates", &split_rates, Some(0), Some(0), None),
            ("fixture-split-rates", &split_rates, None, None, Some(40)),
        ] {
            let expected = summarize_usage(&[request(write, read, reasoning)], table)
                .unwrap()
                .estimated_retail_cost;
            let counts = json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":write,
                "cache_read_tokens":read,"reasoning_tokens":reasoning});
            let one = single(root, model, counts, None);
            let micros = one["estimated_cost_usd_micros"].as_u64();
            assert_eq!(micros.is_some(), expected.is_some(), "{model} {one}");
            if let (Some(micros), Some(dollars)) = (micros, expected) {
                assert_eq!(micros, (dollars * 1_000_000.0).round() as u64, "{model}");
            }
        }
    }

    #[test]
    fn prices_the_spec_conformance_vector() {
        // SPEC-v6 §8: inclusive input 1,000 (200 cache writes, 500 reads) and inclusive output 100
        // (40 reasoning) at 2, 3, 1, 4 and 5 dollars per million is 0.002140 dollars.
        let directory = tempfile::tempdir().unwrap();
        let one = single(
            directory.path(),
            "fixture-spec-vector",
            json!({"input_tokens":1000,"output_tokens":100,"cache_write_tokens":200,
                "cache_read_tokens":500,"reasoning_tokens":40}),
            None,
        );
        assert_eq!(one["estimated_cost_usd_micros"], 2_140);
        assert_eq!(one["estimated_cost_usd"], 0.00214);
    }

    #[test]
    fn one_hour_cache_writes_are_priced_at_the_one_hour_class_or_left_null() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        // A recorded Claude CLI request: every write a one-hour write.
        let usage = json!({"input_tokens":1205,"output_tokens":154,"cache_write_tokens":1203,
            "cache_read_tokens":0,"reasoning_tokens":51});
        let split = |five: u64, hour: u64| json!({"cache_creation":{"ephemeral_5m_input_tokens":five,"ephemeral_1h_input_tokens":hour}});
        let one = single(root, "fixture-claude", usage.clone(), Some(split(0, 1203)));
        // 2 × $4 + 1203 × $8 + 154 × $20 per million: the CLI's own reported total, $0.012712.
        assert_eq!(one["estimated_cost_usd_micros"], 12_712);
        assert_eq!(one["tokens"]["cache_write_1h"], 1203);
        // Five-minute writes keep the row's cache-write rate.
        let one = single(root, "fixture-claude", usage.clone(), Some(split(1203, 0)));
        assert_eq!(one["estimated_cost_usd_micros"], 9_103);
        // A row without a one-hour rate cannot price one-hour writes.
        let one = single(root, "fixture-a", usage.clone(), Some(split(0, 1203)));
        assert_eq!(one["estimated_cost_usd_micros"], Value::Null);
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"cache_write_1h_rate_not_in_table":1})
        );
        // A split that does not add up to the write count is not priced.
        let one = single(root, "fixture-claude", usage, Some(split(3, 1203)));
        assert_eq!(
            one["unpriced_requests_by_reason"],
            json!({"cache_write_duration_split_does_not_reconcile":1})
        );
    }

    #[test]
    fn the_dated_v6_table_adds_only_the_one_hour_class_at_twice_base_input() {
        let pricing = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pricing");
        let table = |name: &str| -> Value {
            serde_json::from_slice(&fs::read(pricing.join(name)).unwrap()).unwrap()
        };
        let (old, new) = (
            table("../archive/v5.3.1/source/pricing/v53-full-pricing-2026-11-28.json"),
            table("v6-pricing-2026-12-09.json"),
        );
        assert_eq!(new["as_of"], "2026-12-09");
        let (old, new) = (
            old["models"].as_object().unwrap(),
            new["models"].as_object().unwrap(),
        );
        assert_eq!(
            old.keys().collect::<Vec<_>>(),
            new.keys().collect::<Vec<_>>()
        );
        for (model, row) in new {
            let mut without = row.clone();
            let one_hour = without
                .as_object_mut()
                .unwrap()
                .remove("cache_write_1h_micros_per_million");
            assert_eq!(&without, &old[model], "{model}");
            match one_hour {
                Some(rate) => {
                    assert!(model.starts_with("claude-"), "{model}");
                    assert_eq!(
                        rate,
                        json!(2 * row["uncached_input_micros_per_million"].as_i64().unwrap())
                    );
                }
                None => assert!(!model.starts_with("claude-"), "{model}"),
            }
        }
        // The shared loader still reads the table, and the one-hour class reaches the pricer.
        let loaded = load_pricing_v52(&pricing.join("v6-pricing-2026-12-09.json")).unwrap();
        let rates = row_rates(&loaded, "claude-opus-5-5").unwrap().unwrap();
        assert_eq!(rates.cache_write_1h, Some(8_000_000));
        let frozen = load_pricing_v52(
            &pricing.join("../archive/v5.3.1/source/pricing/v53-full-pricing-2026-11-28.json"),
        )
        .unwrap();
        assert_eq!(
            row_rates(&frozen, "claude-opus-5-5")
                .unwrap()
                .unwrap()
                .cache_write_1h,
            None
        );
    }
}
