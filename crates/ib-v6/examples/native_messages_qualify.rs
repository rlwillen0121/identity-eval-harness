//! Neutral native-HTTP qualification only; no company or calibration dispatch.
//! cargo run -p ib-v6 --example native_messages_qualify -- PLAN METADATA FRESH_DIR --authorize-neutral-native-probe
use anyhow::{Context, Result, ensure};
use ib_v6::protocol::{
    self, ResponseJournal,
    native_probe::{self, Challenge, NativeTransport},
    probe_policy::{AttemptDecision, AttemptDisposition, ObservedUsage, ProbeGuard, SpendPolicy},
};
use serde_json::{Value, json};
use std::future::Future;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::SystemTime,
};
fn durable(path: &Path, value: &Value) -> Result<()> {
    let mut o = OpenOptions::new();
    o.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    serde_json::to_writer(&mut f, value)?;
    f.write_all(b"\n")?;
    f.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn challenge(kind: &str) -> Challenge {
        Challenge {
            kind: kind.into(),
            system: "This is a neutral transport probe, not a company evaluation.".into(),
            user: "synthetic".into(),
            expected: vec!["0123456789abcdef0123456789abcdef".into()],
        }
    }
    fn complete(input: u64) -> Value {
        json!({"http_status":200,"body_complete":true,"capture":{"completed":true,"inclusive_input_tokens":input,"usage":{"output_tokens":10}},"passed":false})
    }
    #[test]
    fn saved_comparison_rejects_payload_or_source_changes() {
        let prefix = "This is a neutral transport probe, not a company evaluation.";
        let system = format!("{prefix}{}", "s".repeat(1163 - prefix.len()));
        let first = Challenge {
            kind: "system_canary".into(),
            system: system.clone(),
            user: "u".repeat(71),
            expected: vec!["0123456789abcdef0123456789abcdef".into()],
        };
        let second = Challenge {
            kind: "sentinel".into(),
            system: system.clone(),
            user: "u".repeat(protocol::MAX_REQUEST_BYTES - system.len()),
            expected: first.expected.clone(),
        };
        let third = Challenge {
            kind: "native_tool_canary".into(),
            system,
            user: "none".into(),
            expected: vec!["NO_NATIVE_TOOLS".into()],
        };
        let source = serde_json::to_vec(&json!({"route_sha256":"a".repeat(64),"capability":{"model":"claude-opus-5-5-high","effort":"high","max_output_tokens":128000},"requests":[first,second,third]})).unwrap();
        let requests: Vec<Challenge> =
            serde_json::from_slice::<Value>(&source).unwrap()["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| serde_json::from_value(v.clone()).unwrap())
                .collect();
        let calls: Vec<_> = requests[..2].iter().map(|c| {let payload=c.payload().unwrap(); json!({"kind":c.kind,"expected":c.expected,"system_sha256":protocol::digest(c.system.as_bytes()),"user_sha256":protocol::digest(c.user.as_bytes()),"system_bytes":c.system.len(),"user_bytes":c.user.len(),"native_payload_sha256":protocol::digest(serde_json::to_vec(&payload).unwrap()),"native_payload":payload})}).collect();
        let mut plan = json!({"schema":"identitybench.v6.native-messages-comparison.v1","source_plan_sha256":protocol::digest(&source),"source_responses_model":"claude-opus-5-5-high","native_messages_model":native_probe::MODEL,"requested_effort":"high","requested_max_tokens":128000,"maximum_calls":2,"retries":0,"executed":false,"route_sha256":"a".repeat(64),"requests":calls});
        assert_eq!(verify_comparison(&plan, &source).unwrap().len(), 2);
        plan["requests"][0]["native_payload"]["messages"][0]["content"] = json!("changed");
        assert!(verify_comparison(&plan, &source).is_err());
    }
    #[tokio::test]
    async fn mock_comparison_meters_two_completed_calls_and_quarantines_unknown_429() {
        for (mock, expected_calls) in [
            (vec![complete(20), complete(42000)], 2),
            (
                vec![
                    json!({"http_status":429,"body_complete":true}),
                    complete(42000),
                ],
                1,
            ),
            (
                vec![
                    json!({"http_status":200,"body_complete":true,"capture":{"completed":true,"usage":{}}}),
                    complete(42000),
                ],
                1,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let journal = ResponseJournal::create(dir.path().join("ledger.jsonl")).unwrap();
            let mut guard = ProbeGuard::new(
                SpendPolicy::for_model(native_probe::MODEL, native_probe::ALLOWANCE).unwrap(),
                2,
                &"a".repeat(64),
                &"b".repeat(64),
            )
            .unwrap();
            let mut mock = mock.into_iter();
            let receipts = run_comparison(
                &[challenge("system_canary"), challenge("sentinel")],
                &mut guard,
                &journal,
                dir.path(),
                |_| std::future::ready(Ok(mock.next().unwrap())),
            )
            .await
            .unwrap();
            assert_eq!(receipts.len(), expected_calls);
            let lines = fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap();
            assert_eq!(
                lines.matches("neutral_spend_reserved").count(),
                expected_calls
            );
            assert_eq!(
                lines.matches("neutral_spend_settled").count(),
                expected_calls
            );
            if expected_calls == 1 {
                assert!(lines.contains("quarantine"));
            }
        }
    }
}
fn verify_comparison(plan: &Value, source_bytes: &[u8]) -> Result<Vec<Challenge>> {
    let source: Value = serde_json::from_slice(source_bytes)?;
    ensure!(
        plan["schema"] == "identitybench.v6.native-messages-comparison.v1"
            && plan["source_plan_sha256"] == protocol::digest(source_bytes)
            && plan["source_responses_model"] == "claude-opus-5-5-high"
            && plan["native_messages_model"] == native_probe::MODEL
            && plan["requested_effort"] == "high"
            && plan["requested_max_tokens"] == native_probe::ALLOWANCE
            && plan["maximum_calls"] == 2
            && plan["retries"] == 0
            && plan["executed"] == false
            && plan["route_sha256"] == source["route_sha256"]
            && source["capability"]["model"] == "claude-opus-5-5-high"
            && source["capability"]["effort"] == "high"
            && source["capability"]["max_output_tokens"] == native_probe::ALLOWANCE,
        "comparison plan binding rejected"
    );
    let source_requests: Vec<Challenge> = serde_json::from_value(source["requests"].clone())?;
    let calls = plan["requests"]
        .as_array()
        .context("comparison requests missing")?;
    ensure!(
        calls.len() == 2 && source_requests.len() == 3,
        "comparison request count mismatch"
    );
    for (i, (saved, call)) in source_requests.iter().zip(calls).enumerate() {
        ensure!(
            saved.kind == ["system_canary", "sentinel"][i],
            "comparison challenge order mismatch"
        );
        let payload = saved.payload()?;
        ensure!(
            call["kind"] == saved.kind
                && call["expected"] == json!(saved.expected)
                && call["system_sha256"] == protocol::digest(saved.system.as_bytes())
                && call["user_sha256"] == protocol::digest(saved.user.as_bytes())
                && call["system_bytes"] == saved.system.len()
                && call["user_bytes"] == saved.user.len()
                && call["native_payload"] == payload
                && call["native_payload_sha256"] == protocol::digest(serde_json::to_vec(&payload)?),
            "comparison request bytes or payload mismatch"
        );
    }
    ensure!(
        source_requests[0].system.len() + source_requests[0].user.len() == 1234
            && source_requests[1].system.len() + source_requests[1].user.len()
                == protocol::MAX_REQUEST_BYTES,
        "saved comparison envelope mismatch"
    );
    Ok(source_requests.into_iter().take(2).collect())
}
// A complete HTTP 200 stream can be compared even when a canary fails; an
// unresolved rejection, including 429, cannot authorize another dispatch.
fn comparison_may_continue(receipt: &Value) -> bool {
    receipt["http_status"] == 200
        && receipt["body_complete"] == true
        && receipt["capture"]["completed"] == true
        && receipt["transport_error"].is_null()
}
async fn run_comparison<F, Fut>(
    challenges: &[Challenge],
    guard: &mut ProbeGuard,
    journal: &ResponseJournal,
    out: &Path,
    mut call: F,
) -> Result<Vec<Value>>
where
    F: FnMut(Challenge) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    let mut receipts = Vec::new();
    for (index, challenge) in challenges.iter().enumerate() {
        let payload = serde_json::to_vec(&challenge.payload()?)?;
        let reservation = guard.reserve(&challenge.kind, &protocol::digest(&payload), journal)?;
        let receipt = call(challenge.clone()).await?;
        let complete = comparison_may_continue(&receipt);
        let usage = &receipt["capture"]["usage"];
        let observed = ObservedUsage {
            inclusive_input_tokens: receipt["capture"]["inclusive_input_tokens"].as_u64(),
            inclusive_output_tokens: usage["output_tokens"].as_u64(),
            cached_input_tokens: usage["cache_read_input_tokens"].as_u64(),
            reasoning_tokens: None,
            consistent: true,
        };
        let decision = guard.settle(
            &reservation,
            observed,
            if complete {
                AttemptDisposition::Completed
            } else {
                AttemptDisposition::Ambiguous
            },
            journal,
        )?;
        durable(&out.join(format!("call-{index}.json")), &receipt)?;
        receipts.push(receipt);
        if decision != AttemptDecision::Continue {
            break;
        }
    }
    Ok(receipts)
}
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 5 && args[4] == "--authorize-comparison-native-probe" {
        let plan_bytes = fs::read(&args[1]).context("comparison plan unavailable")?;
        let source_bytes = fs::read(&args[2]).context("saved source plan unavailable")?;
        ensure!(
            plan_bytes.len() < 2 * 1024 * 1024 && source_bytes.len() < 2 * 1024 * 1024,
            "plan exceeds bound"
        );
        let plan: Value = serde_json::from_slice(&plan_bytes)?;
        let challenges = verify_comparison(&plan, &source_bytes)?;
        let binary = protocol::digest(fs::read(std::env::current_exe()?)?);
        ensure!(
            plan["native_binary_sha256"] == binary,
            "comparison executable differs from registered binary"
        );
        let policy = SpendPolicy::for_model(native_probe::MODEL, native_probe::ALLOWANCE)?;
        ensure!(
            plan["spend_policy"] == serde_json::to_value(&policy)?,
            "comparison spend policy differs from registered policy"
        );
        let transport = NativeTransport::from_global_cpa()?;
        ensure!(
            plan["route_sha256"] == transport.route_sha256(),
            "comparison route differs from registered route"
        );
        let out = Path::new(&args[3]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(out)?;
        }
        #[cfg(not(unix))]
        anyhow::bail!("private comparison output unsupported");
        durable(&out.join("preregistration.json"), &plan)?;
        let journal = ResponseJournal::create(out.join("ledger.jsonl"))?;
        let mut guard = ProbeGuard::new(policy, 2, &binary, transport.route_sha256())?;
        let receipts = run_comparison(&challenges, &mut guard, &journal, out, |challenge| {
            let transport = &transport;
            let journal = &journal;
            async move { transport.call(&challenge, journal).await }
        })
        .await?;
        let summary = json!({"scope":"native_messages_two_saved_canaries_local_hop","source_plan_sha256":plan["source_plan_sha256"],"comparison_plan_sha256":protocol::digest(&plan_bytes),"calls_dispatched":receipts.len(),"receipts":receipts,"spend":guard.summary(),"native_tool_canary_included":false,"provider_tool_isolation_verified":false,"same_upstream_model_and_revision_verified":false,"ranked_admission":false});
        durable(&out.join("summary.json"), &summary)?;
        println!(
            "{}",
            json!({"calls_dispatched":receipts.len(),"ranked_admission":false})
        );
        return Ok(());
    }
    ensure!(
        args.len() == 5
            && (args[4] == "--authorize-neutral-native-probe" || args[4] == "--prepare-comparison"),
        "source plan, metadata, fresh directory and explicit prepare or neutral-probe mode required"
    );
    let prepare_only = args[4] == "--prepare-comparison";
    let source_bytes = fs::read(&args[1]).context("source plan unavailable")?;
    ensure!(
        source_bytes.len() < 2 * 1024 * 1024,
        "source plan exceeds bound"
    );
    let source: Value = serde_json::from_slice(&source_bytes)?;
    ensure!(
        source["schema"] == "identitybench.v6.transport-probe.v5"
            && source["scope"] == "transport_canaries"
            && source["maximum_calls"] == 3
            && source["retries"] == 0
            && source["ranked_admission"] == false,
        "requires canonical v5 neutral plan"
    );
    let challenges: Vec<Challenge> = serde_json::from_value(source["requests"].clone())?;
    ensure!(
        source["capability"]["model"] == "claude-opus-5-5-high"
            && source["capability"]["effort"] == "high"
            && source["capability"]["max_output_tokens"] == native_probe::ALLOWANCE
            && source["capability"]["api"] == "responses",
        "comparison requires exact registered Opus high Responses source tuple"
    );
    ensure!(challenges.len() == 3, "three canonical challenges required");
    for (c, kind) in challenges
        .iter()
        .zip(["system_canary", "sentinel", "native_tool_canary"])
    {
        ensure!(c.kind == kind, "challenge order mismatch");
        c.payload()?;
    }
    ensure!(
        challenges[1].system.len() + challenges[1].user.len() == protocol::MAX_REQUEST_BYTES,
        "canonical sentinel envelope mismatch"
    );
    ensure!(
        source["system_sha256"] == protocol::digest(ib_v6::dev::SYSTEM),
        "source system changed"
    );
    let nonces = source["nonces"]
        .as_array()
        .context("source challenge nonces missing")?;
    ensure!(
        challenges[1]
            .expected
            .iter()
            .map(|s| json!(s))
            .collect::<Vec<_>>()
            == *nonces
            && challenges[0].expected
                == vec![
                    source["system_canary"]
                        .as_str()
                        .context("source canary missing")?
                        .to_owned()
                ]
            && challenges[2].expected == vec!["NO_NATIVE_TOOLS"],
        "challenge binding mismatch"
    );
    let metadata_bytes = fs::read(&args[2])?;
    let metadata: Value = serde_json::from_slice(&metadata_bytes)?;
    ensure!(
        metadata
            .as_array()
            .is_some_and(
                |all| all.iter().any(|m| m["requested"] == native_probe::MODEL
                    && m["id"] == native_probe::MODEL
                    && m["http"] == 200
                    && m["owned_by"] == "anthropic"
                    && m["max_tokens"] == native_probe::ALLOWANCE)
            ),
        "exact canonical native metadata prerequisite missing"
    );
    let out = Path::new(&args[3]);
    if prepare_only {
        let calls = challenges[..2].iter().map(|c| -> Result<Value> {
            let payload = c.payload()?;
            ensure!(payload["system"].as_str() == Some(c.system.as_str())
                && payload["messages"][0]["content"].as_str() == Some(c.user.as_str()), "native request changed source bytes");
            Ok(json!({"kind":c.kind,"system_sha256":protocol::digest(c.system.as_bytes()),"user_sha256":protocol::digest(c.user.as_bytes()),"system_bytes":c.system.len(),"user_bytes":c.user.len(),"expected":c.expected,"native_payload_sha256":protocol::digest(serde_json::to_vec(&payload)?),"native_payload":payload}))
        }).collect::<Result<Vec<_>>>()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(out)?;
        }
        #[cfg(not(unix))]
        anyhow::bail!("private comparison output unsupported");
        let plan = json!({"schema":"identitybench.v6.native-messages-comparison.v1","scope":"offline_two_saved_canaries","registered_unix_millis":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis(),"native_binary_sha256":protocol::digest(fs::read(std::env::current_exe()?)?),"source_plan_sha256":protocol::digest(&source_bytes),"source_metadata_sha256":protocol::digest(&metadata_bytes),"route_sha256":source["route_sha256"],"source_responses_model":"claude-opus-5-5-high","native_messages_model":native_probe::MODEL,"requested_effort":"high","requested_max_tokens":native_probe::ALLOWANCE,"spend_policy":SpendPolicy::for_model(native_probe::MODEL,native_probe::ALLOWANCE)?,"requests":calls,"maximum_calls":2,"retries":0,"native_tool_canary_included":false,"provider_calls":0,"executed":false,"same_upstream_model_and_revision_verified":false,"ranked_admission":false,"limitations":["Saved Responses alias and native Messages model identifier differ; upstream mapping and exact revision are unverified.","No provider request, successful qualification, delivered effort, speed, or usage is inferred from this offline preparation.","The native tool canary is separate and required by full admission."]});
        verify_comparison(&plan, &source_bytes)?;
        durable(&out.join("comparison-plan.json"), &plan)?;
        println!(
            "{}",
            json!({"scope":"offline_two_saved_canaries","prepared":2,"provider_calls":0,"ranked_admission":false})
        );
        return Ok(());
    }
    let transport = NativeTransport::from_global_cpa()?;
    ensure!(
        source["route_sha256"] == transport.route_sha256(),
        "native and canonical route commitments differ"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = fs::DirBuilder::new();
        b.mode(0o700).create(out)?;
    }
    #[cfg(not(unix))]
    anyhow::bail!("private qualification output unsupported");
    let current_exe = std::env::current_exe()?;
    let payloads: Vec<_> = challenges
        .iter()
        .map(Challenge::payload)
        .collect::<Result<_>>()?;
    let plan = json!({"schema":native_probe::SCHEMA,"scope":"native_neutral_three_canaries_only","registered_unix_millis":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_millis(),"native_binary_sha256":protocol::digest(fs::read(current_exe)?),"source_plan_sha256":protocol::digest(&source_bytes),"source_plan":source,"source_metadata_sha256":protocol::digest(&metadata_bytes),"source_metadata":metadata,"route_sha256":transport.route_sha256(),"api":"anthropic_messages","request_path":"/v1/messages","maximum_calls":3,"maximum_attempts_per_call":1,"retries":0,"requests":payloads,"requested_effort":"high","requested_speed":"fast","requested_service_tier":"standard_only","requested_max_tokens":native_probe::ALLOWANCE,"documentation":["https://platform.claude.com/docs/en/build-with-claude/fast-mode","https://platform.claude.com/docs/en/build-with-claude/effort"],"advertised_ownership":"anthropic","advertised_output_allowance":128000,"upstream_identity_verified":false,"ranked_admission":false});
    durable(&out.join("preregistration.json"), &plan)?;
    let journal = ResponseJournal::create(out.join("ledger.jsonl"))?;
    let mut receipts = Vec::new();
    for (i, c) in challenges.iter().enumerate() {
        let receipt = transport.call(c, &journal).await?;
        durable(&out.join(format!("call-{i}.json")), &receipt)?;
        let passed = receipt["passed"] == true;
        receipts.push(receipt);
        if !passed {
            break;
        }
    }
    let passed = receipts.len() == 3 && receipts.iter().all(|r| r["passed"] == true);
    let summary = json!({"schema":native_probe::SCHEMA,"scope":"local_unsigned_native_CPA_hop_qualification","preregistration_sha256":protocol::digest(fs::read(out.join("preregistration.json"))?),"calls":receipts,"calls_dispatched":receipts.len(),"transport_canaries_passed":passed,"max_output_allowance_accepted_on_hop":receipts.first().is_some_and(|r|r["http_status"]==200),"upstream_identity_verified":false,"effort_delivery_verified":false,"multi_hop_identity_attested":false,"provider_tool_isolation_verified":false,"ranked_admission":false,"limitations":["Canonical v5 challenge strings reused; native serialized envelope has additional transport overhead, recorded separately.","CPA metadata advertises first-party ownership and output cap; neither attests actual upstream model/revision, delivered effort, or maximum output generation.","Only the local-to-CPA HTTP Messages hop is observed. No native company runner, panel registration, company scoring or live calibration was performed.","Original body hashes and safe structural challenge witnesses retain local capture evidence without response bodies, hidden reasoning, arbitrary headers or credentials.","Native high/fast/standard_only request and per-response usage are recorded; absent delivery fields remain unverified."]});
    durable(&out.join("summary.json"), &summary)?;
    println!(
        "{}",
        json!({"calls_dispatched":receipts.len(),"transport_canaries_passed":passed,"ranked_admission":false})
    );
    Ok(())
}
