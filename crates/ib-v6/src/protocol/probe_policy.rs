//! Prospective neutral-probe token spend and attested-rejection retry policy.
//! This is not transport admission, upstream identity proof, or ranked admission.
use super::{ResponseJournal, digest};
use anyhow::{Result, ensure};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub const POLICY_ID: &str = "identitybench.neutral-probe-spend.v1";
pub const ATTESTATION_SCHEMA: &str = "identitybench.pre-inference-rejection.v1";
pub const MAX_PRE_INFERENCE_RETRIES: u8 = 2;
const SIGNATURE_DOMAIN: &[u8] = b"IdentityBench pre-inference rejection v1\0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpendPolicy {
    pub policy_id: String,
    /// Budget selector from the requested route name, never a vendor identity attestation.
    pub family: String,
    pub max_short_input_tokens: u64,
    pub max_sentinel_input_tokens: u64,
    pub max_output_tokens: u64,
}
impl SpendPolicy {
    pub fn for_model(model: &str, max_output_tokens: u64) -> Result<Self> {
        let (family, cap) = if model.starts_with("gpt-") {
            ("openai", 50_000)
        } else if model.starts_with("claude-") {
            ("anthropic", 100_000)
        } else if model.starts_with("gemini-") {
            ("google", 100_000)
        } else {
            anyhow::bail!("no prospective spend profile for requested route family")
        };
        ensure!(max_output_tokens > 0, "output allowance must be positive");
        Ok(Self {
            policy_id: POLICY_ID.into(),
            family: family.into(),
            max_short_input_tokens: 8192,
            max_sentinel_input_tokens: cap,
            max_output_tokens,
        })
    }
    pub fn input_limit(&self, kind: &str) -> Result<u64> {
        match kind {
            "sentinel" => Ok(self.max_sentinel_input_tokens),
            "system_canary" | "native_tool_canary" => Ok(self.max_short_input_tokens),
            _ => anyhow::bail!("unregistered neutral challenge kind"),
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedUsage {
    pub inclusive_input_tokens: Option<u64>,
    pub inclusive_output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub consistent: bool,
}
impl ObservedUsage {
    /// Read preserved raw provider counters. Never infer zero from SDK defaults.
    pub fn from_response(response: &Value) -> Self {
        Self::from_raw_usage(&response["raw"]["raw_usage"])
    }
    pub fn from_raw_usage(usage: &Value) -> Self {
        let input = usage["input_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_tokens"].as_u64());
        let output = usage["output_tokens"]
            .as_u64()
            .or_else(|| usage["completion_tokens"].as_u64());
        let total = usage["total_tokens"].as_u64();
        let reasoning = usage["output_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .or_else(|| usage["completion_tokens_details"]["reasoning_tokens"].as_u64());
        let cache = usage["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_u64());
        let inclusive_output = match (input, output, total, reasoning) {
            (Some(i), Some(o), Some(t), _) if i.checked_add(o) == Some(t) => Some(o),
            (Some(i), Some(o), Some(t), Some(r))
                if i.checked_add(o).and_then(|n| n.checked_add(r)) == Some(t) =>
            {
                o.checked_add(r)
            }
            (Some(i), None, Some(t), _) => t.checked_sub(i),
            (_, Some(o), None, Some(0)) => Some(o),
            _ => None,
        };
        let consistent = cache.zip(input).is_none_or(|(c, i)| c <= i)
            && total.zip(input).is_none_or(|(t, i)| t >= i)
            && !(output.is_some() && total.is_some() && inclusive_output.is_none());
        Self {
            inclusive_input_tokens: input,
            inclusive_output_tokens: inclusive_output,
            cached_input_tokens: cache,
            reasoning_tokens: reasoning,
            consistent,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectionStatement {
    pub schema: String,
    pub issuer_id: String,
    pub rejection_id: String,
    pub dispatch_id: String,
    pub effective_request_sha256: String,
    pub binary_sha256: String,
    pub route_sha256: String,
    pub http_status: u16,
    pub issued_at_unix_s: u64,
    pub expires_at_unix_s: u64,
    pub inference_started: bool,
    pub inclusive_input_tokens: u64,
    pub inclusive_output_tokens: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRejection {
    statement: RejectionStatement,
    signature_hex: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttestedError {
    error: Value,
    identitybench_preinference_attestation: SignedRejection,
}
fn valid_sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn signing_bytes(statement: &RejectionStatement) -> Result<Vec<u8>> {
    let mut bytes = SIGNATURE_DOMAIN.to_vec();
    bytes.extend(serde_json::to_vec(statement)?);
    Ok(bytes)
}
/// Opaque proof: callers cannot turn an HTTP status or JSON boolean into this value.
#[derive(Clone, Debug)]
pub struct VerifiedPreInference {
    statement: RejectionStatement,
    evidence_sha256: String,
    issuer_key_sha256: String,
}
impl VerifiedPreInference {
    pub fn receipt(&self) -> Value {
        json!({"schema":ATTESTATION_SCHEMA,"statement":self.statement,"evidence_sha256":self.evidence_sha256,"issuer_key_sha256":self.issuer_key_sha256,"verified":true})
    }
}
#[derive(Clone, Debug, Default)]
pub struct PreInferenceTrust {
    keys: BTreeMap<String, Vec<u8>>,
}
impl PreInferenceTrust {
    /// Optional Ed25519 public-key pins in owner-only global CPA configuration.
    /// No CLI/caller flag can install a signer, and no credential value is exported.
    pub fn from_global_cpa() -> Result<Self> {
        let directory = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")))
            .ok_or_else(|| anyhow::anyhow!("global configuration unavailable"))?;
        let path = directory.join("config.toml");
        let metadata = std::fs::symlink_metadata(&path)?;
        ensure!(
            metadata.is_file() && metadata.len() <= 2 * 1024 * 1024,
            "invalid global configuration"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "global configuration must be owner-only"
            );
        }
        let text = std::fs::read_to_string(path)
            .map_err(|_| anyhow::anyhow!("global configuration unreadable"))?;
        let config: toml::Value =
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("global configuration malformed"))?;
        let cpa = config
            .get("model_providers")
            .and_then(|v| v.get("cpa"))
            .ok_or_else(|| anyhow::anyhow!("global CPA provider missing"))?;
        let mut keys = BTreeMap::new();
        if let Some(table) = cpa.get("pre_inference_attestation_public_keys") {
            let table = table
                .as_table()
                .ok_or_else(|| anyhow::anyhow!("invalid pre-inference trust pins"))?;
            ensure!(table.len() <= 16, "too many pre-inference trust pins");
            for (id, key) in table {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                    "invalid pre-inference issuer identifier"
                );
                let key = key
                    .as_str()
                    .and_then(|v| hex::decode(v).ok())
                    .filter(|v| v.len() == 32)
                    .ok_or_else(|| anyhow::anyhow!("invalid pre-inference public-key pin"))?;
                keys.insert(id.clone(), key);
            }
        }
        Ok(Self { keys })
    }
    pub fn fingerprint(&self) -> Value {
        let pins: BTreeMap<_, _> = self
            .keys
            .iter()
            .map(|(id, key)| (id, digest(key)))
            .collect();
        json!({"schema":ATTESTATION_SCHEMA,"protected_issuer_pins_sha256":digest(json!(pins).to_string()),"trusted_issuers":self.keys.len()})
    }
    pub fn verify_error(
        &self,
        body: &[u8],
        http_status: u16,
        request_sha256: &str,
        binary_sha256: &str,
        route_sha256: &str,
        now_unix_s: u64,
    ) -> Option<VerifiedPreInference> {
        if body.len() > 1024 * 1024
            || !(matches!(http_status, 408 | 409 | 429) || (500..=599).contains(&http_status))
        {
            return None;
        }
        let error: AttestedError = serde_json::from_slice(body).ok()?;
        if !error.error.is_object() {
            return None;
        }
        let signed = error.identitybench_preinference_attestation;
        let s = &signed.statement;
        if s.schema != ATTESTATION_SCHEMA
            || s.effective_request_sha256 != request_sha256
            || s.binary_sha256 != binary_sha256
            || s.route_sha256 != route_sha256
            || s.http_status != http_status
            || s.inference_started
            || s.inclusive_input_tokens != 0
            || s.inclusive_output_tokens != 0
            || !valid_sha(&s.rejection_id)
            || !valid_sha(&s.dispatch_id)
            || s.issued_at_unix_s > now_unix_s
            || s.expires_at_unix_s < now_unix_s
            || s.expires_at_unix_s
                .checked_sub(s.issued_at_unix_s)
                .is_none_or(|n| n > 600)
        {
            return None;
        }
        let key = self.keys.get(&s.issuer_id)?;
        let signature = hex::decode(&signed.signature_hex).ok()?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&signing_bytes(s).ok()?, &signature)
            .ok()?;
        Some(VerifiedPreInference {
            statement: s.clone(),
            evidence_sha256: digest(body),
            issuer_key_sha256: digest(key),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpendReservation {
    pub id: String,
    pub logical_call: usize,
    pub attempt: u8,
    pub kind: String,
    pub effective_request_sha256: String,
    pub binary_sha256: String,
    pub route_sha256: String,
    pub reserved_input_tokens: u64,
    pub reserved_output_tokens: u64,
}
#[derive(Clone, Debug)]
pub enum AttemptDisposition {
    Completed,
    Ambiguous,
    VerifiedPreInference(Box<VerifiedPreInference>),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AttemptDecision {
    Continue,
    Retry { attempt: u8 },
    Quarantine { reason: String },
    StopBudget { reason: String },
    RetryExhausted,
}
pub struct ProbeGuard {
    policy: SpendPolicy,
    maximum_calls: usize,
    binary_sha256: String,
    route_sha256: String,
    completed: usize,
    dispatched: usize,
    active: Option<SpendReservation>,
    retry: Option<SpendReservation>,
    halted: bool,
    proofs: BTreeSet<String>,
    reservation_nonce: String,
}
impl ProbeGuard {
    pub fn new(
        policy: SpendPolicy,
        logical_calls: usize,
        binary_sha256: &str,
        route_sha256: &str,
    ) -> Result<Self> {
        let mut nonce = [0u8; 32];
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        Self::new_with_nonce(
            policy,
            logical_calls,
            binary_sha256,
            route_sha256,
            &hex::encode(nonce),
        )
    }
    /// Replay uses the preregistered public nonce, never an outcome supplied by a caller.
    pub fn new_with_nonce(
        policy: SpendPolicy,
        logical_calls: usize,
        binary_sha256: &str,
        route_sha256: &str,
        reservation_nonce: &str,
    ) -> Result<Self> {
        ensure!(
            (1..=3).contains(&logical_calls)
                && valid_sha(binary_sha256)
                && valid_sha(route_sha256)
                && valid_sha(reservation_nonce),
            "invalid neutral guard binding"
        );
        Ok(Self {
            policy,
            maximum_calls: logical_calls,
            binary_sha256: binary_sha256.into(),
            route_sha256: route_sha256.into(),
            completed: 0,
            dispatched: 0,
            active: None,
            retry: None,
            halted: false,
            proofs: BTreeSet::new(),
            reservation_nonce: reservation_nonce.into(),
        })
    }
    pub fn reserve(
        &mut self,
        kind: &str,
        effective_request_sha256: &str,
        journal: &ResponseJournal,
    ) -> Result<SpendReservation> {
        ensure!(
            !self.halted && self.active.is_none() && valid_sha(effective_request_sha256),
            "neutral guard refuses dispatch after terminal/active reservation"
        );
        let (logical_call, attempt) = if let Some(prior) = self.retry.as_ref() {
            ensure!(
                prior.kind == kind && prior.effective_request_sha256 == effective_request_sha256,
                "retry changed canonical/effective request"
            );
            ensure!(
                prior.attempt <= MAX_PRE_INFERENCE_RETRIES,
                "neutral retry ceiling exhausted"
            );
            (prior.logical_call, prior.attempt + 1)
        } else {
            ensure!(
                self.completed < self.maximum_calls,
                "neutral logical-call ceiling exhausted"
            );
            (self.completed + 1, 1)
        };
        let reservation = SpendReservation {
            id: digest(format!(
                "{}:{logical_call}:{attempt}:{effective_request_sha256}",
                self.reservation_nonce
            )),
            logical_call,
            attempt,
            kind: kind.into(),
            effective_request_sha256: effective_request_sha256.into(),
            binary_sha256: self.binary_sha256.clone(),
            route_sha256: self.route_sha256.clone(),
            reserved_input_tokens: self.policy.input_limit(kind)?,
            reserved_output_tokens: self.policy.max_output_tokens,
        };
        journal.append(&json!({"event":"neutral_spend_reserved","reservation":reservation,"policy":self.policy}))?;
        self.retry = None;
        self.active = Some(reservation.clone());
        self.dispatched += 1;
        Ok(reservation)
    }
    pub fn settle(
        &mut self,
        reservation: &SpendReservation,
        usage: ObservedUsage,
        disposition: AttemptDisposition,
        journal: &ResponseJournal,
    ) -> Result<AttemptDecision> {
        self.settle_at(reservation, usage, disposition, journal, None)
    }
    /// Preserve the local capture time used when checking signed proof freshness.
    pub fn settle_at(
        &mut self,
        reservation: &SpendReservation,
        usage: ObservedUsage,
        disposition: AttemptDisposition,
        journal: &ResponseJournal,
        observed_unix_s: Option<u64>,
    ) -> Result<AttemptDecision> {
        ensure!(
            self.active.as_ref() == Some(reservation),
            "neutral response has no matching active reservation"
        );
        let mut attestation = None;
        let decision = match disposition {
            AttemptDisposition::VerifiedPreInference(proof) => {
                let s = &proof.statement;
                let matches = s.effective_request_sha256 == reservation.effective_request_sha256
                    && s.binary_sha256 == self.binary_sha256
                    && s.route_sha256 == self.route_sha256
                    && s.dispatch_id == reservation.id;
                if !matches
                    || !self.proofs.insert(s.rejection_id.clone())
                    || usage.inclusive_input_tokens.is_some_and(|n| n > 0)
                    || usage.inclusive_output_tokens.is_some_and(|n| n > 0)
                    || usage.cached_input_tokens.is_some_and(|n| n > 0)
                    || usage.reasoning_tokens.is_some_and(|n| n > 0)
                {
                    AttemptDecision::Quarantine {
                        reason: "pre_inference_attestation_conflict_or_replay".into(),
                    }
                } else {
                    attestation = Some(proof.receipt());
                    if reservation.attempt > MAX_PRE_INFERENCE_RETRIES {
                        AttemptDecision::RetryExhausted
                    } else {
                        self.retry = Some(reservation.clone());
                        AttemptDecision::Retry {
                            attempt: reservation.attempt + 1,
                        }
                    }
                }
            }
            AttemptDisposition::Ambiguous => AttemptDecision::Quarantine {
                reason: "ambiguous_attempt_reservation_retained".into(),
            },
            AttemptDisposition::Completed => {
                self.completed += 1;
                if !usage.consistent
                    || usage.inclusive_input_tokens.is_none()
                    || usage.inclusive_output_tokens.is_none()
                {
                    AttemptDecision::Quarantine {
                        reason: "unmeasured_or_inconsistent_spend".into(),
                    }
                } else if usage
                    .inclusive_input_tokens
                    .is_some_and(|n| n > reservation.reserved_input_tokens)
                {
                    AttemptDecision::StopBudget {
                        reason: "input_token_spend_ceiling_exceeded".into(),
                    }
                } else if usage
                    .inclusive_output_tokens
                    .is_some_and(|n| n > reservation.reserved_output_tokens)
                {
                    AttemptDecision::StopBudget {
                        reason: "output_token_spend_ceiling_exceeded".into(),
                    }
                } else {
                    AttemptDecision::Continue
                }
            }
        };
        journal.append(&json!({"event":"neutral_spend_settled","reservation_id":reservation.id,"usage":usage,"attestation":attestation,"outcome":decision,"ambiguous_reservation_retained":matches!(decision,AttemptDecision::Quarantine{..}),"observed_unix_s":observed_unix_s}))?;
        self.active = None;
        if !matches!(
            decision,
            AttemptDecision::Continue | AttemptDecision::Retry { .. }
        ) {
            self.halted = true;
        }
        Ok(decision)
    }
    pub fn summary(&self) -> Value {
        json!({"policy":self.policy,"maximum_logical_calls":self.maximum_calls,"logical_calls_completed":self.completed,"attempts_dispatched":self.dispatched,"maximum_retries_per_request":MAX_PRE_INFERENCE_RETRIES,"attested_rejection_ids":self.proofs.len(),"halted":self.halted,"ranked_admission":false})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    fn binding() -> String {
        "a".repeat(64)
    }
    fn fixture() -> (tempfile::TempDir, ResponseJournal, ProbeGuard) {
        let directory = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(directory.path().join("ledger.jsonl")).unwrap();
        let guard = ProbeGuard::new(
            SpendPolicy::for_model("claude-opus-5-5-high", 128000).unwrap(),
            3,
            &binding(),
            &binding(),
        )
        .unwrap();
        (directory, journal, guard)
    }
    fn usage(input: u64) -> ObservedUsage {
        ObservedUsage::from_raw_usage(
            &json!({"input_tokens":input,"output_tokens":10,"total_tokens":input+10,"output_tokens_details":{"reasoning_tokens":3}}),
        )
    }
    fn signed(reservation: &SpendReservation, serial: u8) -> (PreInferenceTrust, Vec<u8>) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let trust = PreInferenceTrust {
            keys: BTreeMap::from([("test".into(), key.public_key().as_ref().to_vec())]),
        };
        let statement = RejectionStatement {
            schema: ATTESTATION_SCHEMA.into(),
            issuer_id: "test".into(),
            rejection_id: format!("{serial:064x}"),
            dispatch_id: reservation.id.clone(),
            effective_request_sha256: reservation.effective_request_sha256.clone(),
            binary_sha256: reservation.binary_sha256.clone(),
            route_sha256: reservation.route_sha256.clone(),
            http_status: 429,
            issued_at_unix_s: 100,
            expires_at_unix_s: 200,
            inference_started: false,
            inclusive_input_tokens: 0,
            inclusive_output_tokens: 0,
        };
        let signature = key.sign(&signing_bytes(&statement).unwrap());
        (trust,serde_json::to_vec(&json!({"error":{},"identitybench_preinference_attestation":{"statement":statement,"signature_hex":hex::encode(signature.as_ref())}})).unwrap())
    }
    fn proof(
        trust: &PreInferenceTrust,
        body: &[u8],
        reservation: &SpendReservation,
    ) -> VerifiedPreInference {
        trust
            .verify_error(
                body,
                429,
                &reservation.effective_request_sha256,
                &reservation.binary_sha256,
                &reservation.route_sha256,
                150,
            )
            .unwrap()
    }
    #[test]
    fn family_budgets_do_not_add_a_lower_token_admission_gate() {
        assert_eq!(
            SpendPolicy::for_model("gpt-6.2-sol", 128000)
                .unwrap()
                .max_sentinel_input_tokens,
            50000
        );
        assert_eq!(
            SpendPolicy::for_model("gemini-4-argon-high", 32768)
                .unwrap()
                .max_sentinel_input_tokens,
            100000
        );
        for input in [8000, 32000, 90206] {
            let (_dir, journal, mut guard) = fixture();
            let r = guard.reserve("sentinel", &binding(), &journal).unwrap();
            assert_eq!(
                guard
                    .settle(&r, usage(input), AttemptDisposition::Completed, &journal)
                    .unwrap(),
                AttemptDecision::Continue
            );
        }
        let (_dir, journal, mut guard) = fixture();
        let r = guard.reserve("sentinel", &binding(), &journal).unwrap();
        assert!(matches!(
            guard
                .settle(&r, usage(100001), AttemptDisposition::Completed, &journal)
                .unwrap(),
            AttemptDecision::StopBudget { .. }
        ));
        assert!(
            guard
                .reserve("native_tool_canary", &binding(), &journal)
                .is_err()
        );
    }
    #[test]
    fn unknown_429_and_unmeasured_usage_quarantine_instead_of_refund() {
        for disposition in [AttemptDisposition::Ambiguous, AttemptDisposition::Completed] {
            let (dir, journal, mut guard) = fixture();
            let r = guard
                .reserve("system_canary", &binding(), &journal)
                .unwrap();
            assert!(matches!(
                guard
                    .settle(&r, ObservedUsage::default(), disposition, &journal)
                    .unwrap(),
                AttemptDecision::Quarantine { .. }
            ));
            assert!(
                guard
                    .reserve("system_canary", &binding(), &journal)
                    .is_err()
            );
            let events = std::fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap();
            assert!(events.contains("\"ambiguous_reservation_retained\":true"));
        }
    }
    #[test]
    fn only_two_signed_dispatch_bound_retries_and_no_request_change() {
        let (_dir, journal, mut guard) = fixture();
        for attempt in 1..=3 {
            let r = guard
                .reserve("system_canary", &binding(), &journal)
                .unwrap();
            assert_eq!(r.attempt, attempt);
            let (trust, body) = signed(&r, attempt);
            let decision = guard
                .settle(
                    &r,
                    ObservedUsage::default(),
                    AttemptDisposition::VerifiedPreInference(Box::new(proof(&trust, &body, &r))),
                    &journal,
                )
                .unwrap();
            assert_eq!(
                decision,
                if attempt < 3 {
                    AttemptDecision::Retry {
                        attempt: attempt + 1,
                    }
                } else {
                    AttemptDecision::RetryExhausted
                }
            );
            if attempt < 3 {
                assert!(
                    guard
                        .reserve("system_canary", &"b".repeat(64), &journal)
                        .is_err()
                );
            }
        }
        assert!(
            guard
                .reserve("system_canary", &binding(), &journal)
                .is_err()
        );
        assert_eq!(guard.summary()["attempts_dispatched"], 3);
        assert_eq!(guard.summary()["logical_calls_completed"], 0);
    }
    #[test]
    fn proof_for_an_earlier_dispatch_cannot_release_later_ambiguity() {
        let (_dir, journal, mut guard) = fixture();
        let first = guard
            .reserve("system_canary", &binding(), &journal)
            .unwrap();
        let (trust, body) = signed(&first, 1);
        let verified = proof(&trust, &body, &first);
        assert!(matches!(
            guard
                .settle(
                    &first,
                    ObservedUsage::default(),
                    AttemptDisposition::VerifiedPreInference(Box::new(verified.clone())),
                    &journal
                )
                .unwrap(),
            AttemptDecision::Retry { .. }
        ));
        let later = guard
            .reserve("system_canary", &binding(), &journal)
            .unwrap();
        assert_ne!(first.id, later.id);
        assert!(matches!(
            guard
                .settle(
                    &later,
                    ObservedUsage::default(),
                    AttemptDisposition::VerifiedPreInference(Box::new(verified)),
                    &journal
                )
                .unwrap(),
            AttemptDecision::Quarantine { .. }
        ));
    }
    #[test]
    fn signature_expiry_binary_route_and_boolean_claims_fail_closed() {
        let (_dir, journal, mut guard) = fixture();
        let r = guard
            .reserve("system_canary", &binding(), &journal)
            .unwrap();
        let (trust, body) = signed(&r, 1);
        assert!(
            trust
                .verify_error(&body, 429, &binding(), &"b".repeat(64), &binding(), 150)
                .is_none()
        );
        assert!(
            trust
                .verify_error(&body, 429, &binding(), &binding(), &"b".repeat(64), 150)
                .is_none()
        );
        assert!(
            trust
                .verify_error(&body, 429, &binding(), &binding(), &binding(), 201)
                .is_none()
        );
        assert!(
            PreInferenceTrust::default()
                .verify_error(&body, 429, &binding(), &binding(), &binding(), 150)
                .is_none()
        );
        let mut tampered: Value = serde_json::from_slice(&body).unwrap();
        tampered["identitybench_preinference_attestation"]["statement"]["inference_started"] =
            json!(true);
        assert!(
            trust
                .verify_error(
                    tampered.to_string().as_bytes(),
                    429,
                    &binding(),
                    &binding(),
                    &binding(),
                    150
                )
                .is_none()
        );
        assert!(
            trust
                .verify_error(
                    br#"{"error":{},"pre_inference":true}"#,
                    429,
                    &binding(),
                    &binding(),
                    &binding(),
                    150
                )
                .is_none()
        );
    }
    #[test]
    fn metering_retains_raw_reasoning_and_cache_components() {
        let inclusive = ObservedUsage::from_raw_usage(
            &json!({"input_tokens":45000,"output_tokens":70,"total_tokens":45070,"input_tokens_details":{"cached_tokens":40000},"output_tokens_details":{"reasoning_tokens":50}}),
        );
        assert_eq!(inclusive.inclusive_input_tokens, Some(45000));
        assert_eq!(inclusive.inclusive_output_tokens, Some(70));
        let additive = ObservedUsage::from_raw_usage(
            &json!({"input_tokens":45000,"output_tokens":20,"total_tokens":45070,"output_tokens_details":{"reasoning_tokens":50}}),
        );
        assert_eq!(additive.inclusive_output_tokens, Some(70));
        assert_eq!(
            ObservedUsage::from_raw_usage(&Value::Null).inclusive_input_tokens,
            None
        );
    }
}
