//! Public guard conformance: budgets constrain spend, never redefine byte-marker retrieval.
use ib_v6::protocol::{
    ResponseJournal,
    probe_policy::{AttemptDecision, AttemptDisposition, ObservedUsage, ProbeGuard, SpendPolicy},
};
use serde_json::{Value, json};

#[test]
fn completed_low_count_is_budget_safe_and_large_observed_count_stops_next_dispatch() {
    for (model, input, continues) in [
        ("gpt-6.2-sol", 8000, true),
        ("gpt-6.2-sol", 50001, false),
        ("claude-opus-5-5-high", 90205, true),
        ("claude-opus-5-5-high", 100001, false),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let journal = ResponseJournal::create(directory.path().join("ledger.jsonl")).unwrap();
        let binary = "a".repeat(64);
        let route = "b".repeat(64);
        let request = "c".repeat(64);
        let mut guard = ProbeGuard::new(
            SpendPolicy::for_model(model, 128000).unwrap(),
            3,
            &binary,
            &route,
        )
        .unwrap();
        let reservation = guard.reserve("sentinel", &request, &journal).unwrap();
        assert_eq!(reservation.binary_sha256, binary);
        assert_eq!(reservation.route_sha256, route);
        let decision = guard
            .settle(
                &reservation,
                ObservedUsage::from_raw_usage(
                    &json!({"input_tokens":input,"output_tokens":10,"total_tokens":input+10}),
                ),
                AttemptDisposition::Completed,
                &journal,
            )
            .unwrap();
        assert_eq!(decision == AttemptDecision::Continue, continues);
        assert_eq!(
            guard
                .reserve("native_tool_canary", &request, &journal)
                .is_ok(),
            continues
        );
        assert_eq!(guard.summary()["ranked_admission"], false);
    }
}

#[test]
fn unknown_rate_limit_preserves_reservation_and_never_claims_zero_spend() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ledger.jsonl");
    let journal = ResponseJournal::create(&path).unwrap();
    let mut guard = ProbeGuard::new(
        SpendPolicy::for_model("gemini-4-argon-high", 65536).unwrap(),
        3,
        &"a".repeat(64),
        &"b".repeat(64),
    )
    .unwrap();
    let reservation = guard
        .reserve("system_canary", &"c".repeat(64), &journal)
        .unwrap();
    let decision = guard
        .settle(
            &reservation,
            ObservedUsage::from_raw_usage(&Value::Null),
            AttemptDisposition::Ambiguous,
            &journal,
        )
        .unwrap();
    assert!(matches!(decision, AttemptDecision::Quarantine { .. }));
    assert!(
        guard
            .reserve("system_canary", &"c".repeat(64), &journal)
            .is_err()
    );
    let events = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["ambiguous_reservation_retained"], true);
    assert_eq!(events[1]["usage"]["inclusive_input_tokens"], Value::Null);
    assert_eq!(events[1]["attestation"], Value::Null);
    assert_eq!(guard.summary()["attempts_dispatched"], 1);
}
