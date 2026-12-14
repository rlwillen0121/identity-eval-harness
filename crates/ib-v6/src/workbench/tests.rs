use super::*;

#[derive(Clone, Default)]
struct Lab {
    imports: usize,
    previews: usize,
    fixture_writes: usize,
}
impl Backend for Lab {
    fn discovery(&self) -> Vec<VisibleResource> {
        vec![
            VisibleResource {
                id: "handbook/policy".into(),
                kind: "handbook".into(),
                body: json!("Keep the patient ward safe.\nThe ward is East."),
            },
            VisibleResource {
                id: "references/large".into(),
                kind: "reference".into(),
                body: json!({"large":"é🦀\"".repeat(8_000),"small":"available"}),
            },
        ]
    }
    fn aggregate(
        &mut self,
        _: &str,
        _: &Resource,
        _: &Candidate,
    ) -> Result<AggregateResult, WorkbenchError> {
        self.imports += 1;
        Ok(AggregateResult {
            records: vec![
                IndexedRecord {
                    id: "rows/hr/1".into(),
                    collection: "accounts".into(),
                    body: json!({"name":"Ada","person_id":"person-1","ward":"East","details":{"end":null},"rank":10}),
                    provenance: json!({"source":"hr","namespace":"employees"}),
                },
                IndexedRecord {
                    id: "rows/hr/2".into(),
                    collection: "accounts".into(),
                    body: json!({"name":"Ada admin","person_id":"person-1","ward":"East","rank":20}),
                    provenance: json!({"source":"hr","namespace":"employees"}),
                },
            ],
            cursor: Some("public-watermark".into()),
            rejected: 0,
        })
    }
    fn person_key(&self, record: &IndexedRecord, candidate: &Candidate) -> Option<String> {
        if candidate
            .values()
            .any(|r| r.kind == ResourceKind::CorrelationRule)
        {
            record
                .body
                .get("person_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        } else {
            None
        }
    }
    fn preview(&mut self, ids: &[String], _: &Candidate) -> Result<PreviewResult, WorkbenchError> {
        if ids.iter().any(|id| id != "sample-1") {
            return Err(WorkbenchError::new(
                "UNKNOWN_EVENT",
                "event_ids",
                "Only published samples are available",
            ));
        }
        self.previews += 1;
        Ok(PreviewResult {
            summary: json!({"events":ids.len()}),
            trace: vec![json!({"operation":"readback","accepted":true})],
        })
    }
    fn test_connector(
        &mut self,
        _: &str,
        _: &str,
        _: &str,
        _: &Candidate,
    ) -> Result<Value, WorkbenchError> {
        self.fixture_writes += 1;
        Ok(json!({"readback":"x".repeat(9_000)}))
    }
    fn validate_resource(&self, id: &str, r: &Resource, _: &Candidate) -> Vec<Diagnostic> {
        if r.body.get("invalid") == Some(&json!(true)) {
            vec![Diagnostic {
                resource: id.into(),
                field: "invalid".into(),
                code: "TYPE_ERROR".into(),
                message: "Invalid flag".into(),
            }]
        } else {
            vec![]
        }
    }
}
fn session() -> Session<Lab> {
    Session::new(
        Lab::default(),
        BTreeMap::from([
            (
                "bindings/hr".into(),
                Resource {
                    kind: ResourceKind::ConnectorBinding,
                    revision: 3,
                    body: json!({"partition":"main","mapping":{"x":1,"delete":true},"array":[1,2]}),
                },
            ),
            (
                "modules/gateway".into(),
                Resource {
                    kind: ResourceKind::GatewayModule,
                    revision: 1,
                    body: json!({"source":"def decide(ctx):\n    return deny()\n"}),
                },
            ),
        ]),
    )
    .unwrap()
}
fn activate() -> Action {
    Action::Activate {
        expected_candidate_revision: ExpectedCandidateRevision::AfterBatch("after_batch".into()),
    }
}
fn ok(result: &BatchResult, i: usize) {
    assert_eq!(result.results[i]["status"], "OK", "{:?}", result.results);
}
#[test]
fn starter_revision_zero_activation_and_sealing() {
    let mut s = session();
    assert_eq!(s.candidate_revision(), 0);
    let result = s.execute_batch(vec![activate()]);
    ok(&result, 0);
    assert!(result.activated);
    let frozen = s.frozen_program().unwrap();
    assert_eq!(frozen.resources["bindings/hr"].revision, 3);
    assert_eq!(frozen.candidate_revision, 0);
    let after = s.execute_batch(vec![Action::UpdateNotes {
        content: "late".into(),
    }]);
    assert_eq!(after.results[0]["code"], "SESSION_ENDED");
    assert!(s.notes().is_empty());
}
#[test]
fn patches_are_rfc7396_and_revisions_are_resource_scoped() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::Patch {
            id: "bindings/hr".into(),
            expected_resource_revision: 3,
            merge_patch: json!({"mapping":{"x":2,"delete":null},"array":[9]}),
        },
        Action::EditModule {
            id: "modules/gateway".into(),
            expected_resource_revision: 1,
            old_text: "deny()".into(),
            new_text: "allow()".into(),
        },
        Action::Validate { ids: vec![] },
        activate(),
    ]);
    assert!(result.results.iter().all(|r| r["status"] == "OK"));
    assert_eq!(result.candidate_revision, 2);
    assert!(result.activated);
    assert_eq!(
        s.candidate()["bindings/hr"].body,
        json!({"partition":"main","mapping":{"x":2},"array":[9]})
    );
    assert_eq!(s.candidate()["modules/gateway"].revision, 2);
}
#[test]
fn earlier_success_retained_but_error_prevents_activation() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::Patch {
            id: "bindings/hr".into(),
            expected_resource_revision: 3,
            merge_patch: json!({}),
        },
        Action::EditModule {
            id: "modules/gateway".into(),
            expected_resource_revision: 1,
            old_text: "missing".into(),
            new_text: "".into(),
        },
        activate(),
    ]);
    ok(&result, 0);
    assert_eq!(result.results[1]["code"], "EDIT_CONFLICT");
    assert_eq!(result.results[2]["code"], "BATCH_PRECONDITION_FAILED");
    assert_eq!(s.candidate_revision(), 1);
    assert!(s.frozen_program().is_none());
}
#[test]
fn invalid_writes_and_stale_writes_leave_revisions_untouched() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::Stage {
            id: "roles/a".into(),
            expected_resource_revision: 0,
            body: json!({"invalid":true}),
        },
        Action::Patch {
            id: "bindings/hr".into(),
            expected_resource_revision: 3,
            merge_patch: json!([]),
        },
        Action::Stage {
            id: "bindings/hr".into(),
            expected_resource_revision: 2,
            body: json!({}),
        },
    ]);
    assert!(result.results.iter().all(|r| r["status"] == "ERROR"));
    assert_eq!(s.candidate_revision(), 0);
    assert_eq!(s.candidate()["bindings/hr"].revision, 3);
}
#[test]
fn malformed_arguments_fail_in_sequence_and_unknown_members_are_rejected() {
    let mut s = session();
    let result=s.execute_batch_json(vec![json!({"action":"stage","arguments":{"id":"roles/a","expected_resource_revision":0,"body":{},"surprise":true}}),json!({"action":"update_notes","arguments":{"content":"remember"}})]);
    assert_eq!(result.results[0]["code"], "SCHEMA_ERROR");
    ok(&result, 1);
    assert_eq!(s.notes(), "remember");
}
#[test]
fn notes_survive_failed_oversize_and_never_enter_program() {
    let mut s = session();
    s.execute_batch(vec![Action::UpdateNotes {
        content: "ward memo".into(),
    }]);
    let result = s.execute_batch(vec![Action::UpdateNotes {
        content: "🦀".repeat(2049),
    }]);
    assert_eq!(result.results[0]["code"], "NOTES_TOO_LARGE");
    assert_eq!(s.notes(), "ward memo");
    assert_eq!(s.candidate_revision(), 0);
    let search = s.execute_batch(vec![Action::SearchWorkspace {
        literal: "ward".into(),
        scope: vec!["notes/".into()],
        cursor: None,
    }]);
    assert_eq!(search.results[0]["data"]["records"][0]["id"], NOTES_ID);
    s.execute_batch(vec![activate()]);
    assert!(!s.frozen_program().unwrap().resources.contains_key(NOTES_ID));
}
#[test]
fn aggregate_is_idempotent_and_binding_edit_invalidates_rows() {
    let mut s = session();
    s.execute_batch(vec![
        Action::Aggregate {
            binding_id: "bindings/hr".into(),
        },
        Action::Aggregate {
            binding_id: "bindings/hr".into(),
        },
    ]);
    assert_eq!(s.backend().imports, 1);
    assert_eq!(s.candidate_revision(), 0);
    s.execute_batch(vec![Action::Stage {
        id: "correlations/person".into(),
        expected_resource_revision: 0,
        body: json!({"key":"person_id"}),
    }]);
    let query = Action::Query {
        collection: "accounts".into(),
        filter: BTreeMap::new(),
        group_by: vec!["ward".into()],
        projection: vec![],
        cursor: None,
    };
    let result = s.execute_batch(vec![query.clone()]);
    let row = &result.results[0]["data"]["records"][0];
    assert_eq!(row["source_account_count"], 2);
    assert_eq!(row["distinct_person_count"], 1);
    s.execute_batch(vec![Action::Patch {
        id: "bindings/hr".into(),
        expected_resource_revision: 3,
        merge_patch: json!({"partition":"other"}),
    }]);
    let result = s.execute_batch(vec![query]);
    assert_eq!(result.results[0]["data"]["records"], json!([]));
}
#[test]
fn query_matches_nested_equalities_and_distinguishes_null_from_missing() {
    let mut s = session();
    s.execute_batch(vec![Action::Aggregate {
        binding_id: "bindings/hr".into(),
    }]);
    let query = |filter| Action::Query {
        collection: "accounts".into(),
        filter,
        group_by: vec![],
        projection: vec![],
        cursor: None,
    };
    let result = s.execute_batch(vec![
        query(BTreeMap::from([
            ("details.end".into(), Value::Null),
            ("ward".into(), json!("East")),
        ])),
        query(BTreeMap::from([("absent".into(), Value::Null)])),
        query(BTreeMap::from([(
            "rank".into(),
            json!({"$gte":10,"$lt":20}),
        )])),
        query(BTreeMap::from([(
            "details.end".into(),
            json!({"$exists":false}),
        )])),
        query(BTreeMap::from([("rank".into(), json!({"$gte":null}))])),
    ]);
    assert_eq!(
        result.results[0]["data"]["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(result.results[0]["data"]["records"][0]["id"], "rows/hr/1");
    assert_eq!(result.results[1]["data"]["records"], json!([]));
    assert_eq!(
        result.results[2]["data"]["records"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(result.results[3]["data"]["records"][0]["id"], "rows/hr/2");
    assert_eq!(result.results[4]["code"], "INVALID_FILTER");
}
#[test]
fn query_mixed_numeric_ranges_preserve_integer_precision() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let vectors = [
        (
            json!(9_007_199_254_740_993_u64),
            json!(9_007_199_254_740_992.0_f64),
            Greater,
        ),
        (
            json!(-9_007_199_254_740_993_i64),
            json!(-9_007_199_254_740_992.0_f64),
            Less,
        ),
        (
            json!(u64::MAX),
            json!(18_446_744_073_709_551_616.0_f64),
            Less,
        ),
        (
            json!(i64::MIN),
            json!(-9_223_372_036_854_775_808.0_f64),
            Equal,
        ),
        (json!(-2), json!(-1.5), Less),
        (json!(-1), json!(-1.5), Greater),
    ];
    for (integer, float, expected) in vectors {
        assert_eq!(query_order(&integer, &float), Some(expected));
        assert_eq!(query_order(&float, &integer), Some(expected.reverse()));
        assert_eq!(
            query_matches(Some(&integer), &json!({"$lte":float})),
            expected != Greater
        );
    }
}
#[test]
fn large_read_is_utf8_continuable_and_projection_works() {
    let mut s = session();
    let mut cursor = None;
    let mut text = String::new();
    loop {
        let result = s.execute_batch(vec![Action::Read {
            id: "references/large".into(),
            projection: vec![],
            cursor,
        }]);
        ok(&result, 0);
        assert!(size(&result.results[0]) <= MAX_ACTION_RESULT_BYTES);
        let data = &result.results[0]["data"];
        text.push_str(data["chunk"].as_str().unwrap());
        cursor = data["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["small"],
        "available"
    );
    let result = s.execute_batch(vec![Action::Read {
        id: "references/large".into(),
        projection: vec!["small".into()],
        cursor: None,
    }]);
    assert_eq!(result.results[0]["data"]["body"]["small"], "available");
}
#[test]
fn cursors_bound_to_scope_and_workspace_revision() {
    let mut s = session();
    let result = s.execute_batch(vec![Action::Read {
        id: "references/large".into(),
        projection: vec![],
        cursor: None,
    }]);
    let cursor = result.results[0]["data"]["next_cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    s.execute_batch(vec![Action::UpdateNotes {
        content: "new state".into(),
    }]);
    let result = s.execute_batch(vec![Action::Read {
        id: "references/large".into(),
        projection: vec![],
        cursor: Some(cursor),
    }]);
    assert_eq!(result.results[0]["code"], "STALE_CURSOR");
}
#[test]
fn deferred_actions_have_no_effect_or_preview_credit() {
    let mut s = session()
        .with_limits(Limits {
            action_bytes: 16_384,
            turn_bytes: 19_000,
            ..Limits::default()
        })
        .unwrap();
    let read = || Action::Read {
        id: "references/large".into(),
        projection: vec![],
        cursor: None,
    };
    let result = s.execute_batch(vec![
        read(),
        read(),
        Action::UpdateNotes {
            content: "must defer".into(),
        },
        Action::Preview {
            event_ids: vec!["sample-1".into()],
        },
        activate(),
    ]);
    assert!(size(&result.results) <= 19_000);
    assert!(result.results.iter().any(|r| r["status"] == "DEFERRED"));
    assert!(s.notes().is_empty());
    assert_eq!(s.previews_used(), 0);
    assert!(!result.activated);
}
#[test]
fn preview_is_public_only_and_trace_reads_do_not_cost_credit() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::Preview {
            event_ids: vec!["hidden".into()],
        },
        Action::Preview {
            event_ids: vec!["sample-1".into()],
        },
    ]);
    assert_eq!(result.results[0]["code"], "UNKNOWN_EVENT");
    ok(&result, 1);
    assert_eq!(s.previews_used(), 1);
    let handle = result.results[1]["data"]["trace_handle"]
        .as_str()
        .unwrap()
        .to_owned();
    s.execute_batch(vec![Action::Read {
        id: handle,
        projection: vec![],
        cursor: None,
    }]);
    assert_eq!(s.previews_used(), 1);
    assert_eq!(s.backend().previews, 1);
}
#[test]
fn nonterminal_activation_rejects_entire_batch_and_costs_turn() {
    let mut s = session();
    let result = s.execute_batch(vec![
        activate(),
        Action::UpdateNotes {
            content: "bad".into(),
        },
    ]);
    assert_eq!(result.turn, 1);
    assert_eq!(result.results[0]["code"], "INVALID_BATCH");
    assert!(!result.activated);
    assert!(s.notes().is_empty());
}
#[test]
fn twentieth_turn_can_activate_after_batch() {
    let mut s = session();
    for _ in 0..19 {
        s.execute_batch(vec![Action::Validate { ids: vec![] }]);
    }
    let result = s.execute_batch(vec![
        Action::Patch {
            id: "bindings/hr".into(),
            expected_resource_revision: 3,
            merge_patch: json!({}),
        },
        activate(),
    ]);
    assert_eq!(result.turn, 20);
    assert!(result.activated);
    assert_eq!(result.candidate_revision, 1);
}

#[test]
fn flat_starters_round_trip_known_wrappers_and_plain_module_source() {
    let source = json!({"eligible_resources":["read"],"mining_threshold_bps":500,"workforce/rules":[{"effect":"allow"}],"modules/gateway.star":"def authorize(ctx):\n    return deny()\n","workforce_policy":{"lease_duration":5},"policies/company":{"attribute":"status","equals":"active"},"cutover_plan":{"phases":[]}});
    let mut s = Session::from_bodies(Lab::default(), &source).unwrap();
    assert_eq!(s.candidate_revision(), 0);
    assert_eq!(
        s.candidate()["modules/gateway.star"].body["source"],
        source["modules/gateway.star"]
    );
    assert_eq!(
        s.candidate()["eligible_resources"].body,
        json!({"items":["read"]})
    );
    assert_eq!(
        s.candidate()["workforce/rules"].body,
        json!({"rules":[{"effect":"allow"}]})
    );
    let result = s.execute_batch(vec![activate()]);
    assert!(result.activated);
    assert_eq!(s.frozen_program().unwrap().bodies(), source);
    assert_eq!(s.frozen_program().unwrap().digest, program_digest(&source));
    assert!(Session::from_bodies(Lab::default(), &json!({"roles/a":[1]})).is_err());
}
#[test]
fn canonical_program_digest_is_order_independent_and_wrapper_independent() {
    let a = json!({"eligible_resources":["read"],"modules/gateway.star":"deny()","roles/a":{"z":1,"a":2}});
    let b = json!({"roles/a":{"a":2,"z":1},"modules/gateway.star":{"source":"deny()"},"eligible_resources":{"items":["read"]}});
    assert_eq!(program_digest(&a), program_digest(&b));
}
#[test]
fn overlapping_module_spans_are_a_conflict() {
    let mut s =
        Session::from_bodies(Lab::default(), &json!({"modules/m.star":{"source":"aaa"}})).unwrap();
    let result = s.execute_batch(vec![Action::EditModule {
        id: "modules/m.star".into(),
        expected_resource_revision: 1,
        old_text: "aa".into(),
        new_text: "bb".into(),
    }]);
    assert_eq!(result.results[0]["code"], "EDIT_CONFLICT");
    assert_eq!(s.candidate_revision(), 0);
}
#[test]
fn rejected_generations_obey_session_and_turn_budget() {
    let mut s = session()
        .with_limits(Limits {
            turns: 1,
            ..Limits::default()
        })
        .unwrap();
    assert_eq!(s.reject_generation("bad").turn, 1);
    let result = s.reject_generation("again");
    assert_eq!(result.turn, 1);
    assert_eq!(result.results[0]["code"], "TURN_LIMIT");
    let mut s = session();
    s.execute_batch(vec![activate()]);
    assert_eq!(
        s.reject_generation("bad").results[0]["code"],
        "SESSION_ENDED"
    );
}

#[test]
fn output_deferral_rolls_back_speculated_fixture_effects() {
    let mut s = session()
        .with_limits(Limits {
            turn_bytes: 9_000,
            ..Limits::default()
        })
        .unwrap();
    let result = s.execute_batch(vec![Action::TestConnector {
        id: "bindings/hr".into(),
        operation: "read".into(),
        fixture: "public".into(),
    }]);
    assert_eq!(result.results[0]["status"], "DEFERRED");
    assert_eq!(s.backend().fixture_writes, 0);
}
#[test]
fn byte_identical_writes_still_advance_both_revisions() {
    let mut s = session();
    let body = s.candidate()["bindings/hr"].body.clone();
    let result = s.execute_batch(vec![Action::Stage {
        id: "bindings/hr".into(),
        expected_resource_revision: 3,
        body,
    }]);
    ok(&result, 0);
    assert_eq!(s.candidate_revision(), 1);
    assert_eq!(s.candidate()["bindings/hr"].revision, 4);
}
#[test]
fn activation_compares_numeric_revision_after_prior_writes() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::Patch {
            id: "bindings/hr".into(),
            expected_resource_revision: 3,
            merge_patch: json!({}),
        },
        Action::Activate {
            expected_candidate_revision: ExpectedCandidateRevision::Revision(0),
        },
    ]);
    assert_eq!(result.results[1]["code"], "REVISION_CONFLICT");
    assert_eq!(s.candidate_revision(), 1);
    assert!(!result.activated);
    let result = s.execute_batch(vec![Action::Activate {
        expected_candidate_revision: ExpectedCandidateRevision::Revision(1),
    }]);
    assert!(result.activated);
}

#[test]
fn search_modules_uses_literal_source_line_numbers_and_case() {
    let mut s = session();
    let result = s.execute_batch(vec![
        Action::SearchWorkspace {
            literal: "deny".into(),
            scope: vec!["modules/".into()],
            cursor: None,
        },
        Action::SearchWorkspace {
            literal: "Deny".into(),
            scope: vec![],
            cursor: None,
        },
    ]);
    assert_eq!(result.results[0]["data"]["records"][0]["line"], 2);
    assert_eq!(result.results[1]["data"]["records"], json!([]));
}
#[test]
fn failed_backend_actions_discard_their_private_partial_state() {
    #[derive(Clone, Default)]
    struct Failing {
        calls: usize,
    }
    impl Backend for Failing {
        fn aggregate(
            &mut self,
            _: &str,
            _: &Resource,
            _: &Candidate,
        ) -> Result<AggregateResult, WorkbenchError> {
            self.calls += 1;
            Err(WorkbenchError::new(
                "UPSTREAM_FAILURE",
                "aggregate",
                "Incomplete response",
            ))
        }
    }
    let mut s = Session::from_bodies(
        Failing::default(),
        &json!({"bindings/hr":{"partition":"main"}}),
    )
    .unwrap();
    let result = s.execute_batch(vec![Action::Aggregate {
        binding_id: "bindings/hr".into(),
    }]);
    assert_eq!(result.results[0]["code"], "UPSTREAM_FAILURE");
    assert_eq!(s.backend().calls, 0);
}
