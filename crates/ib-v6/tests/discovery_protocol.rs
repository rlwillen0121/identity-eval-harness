use ib_v6::{
    companies,
    dev::{PublicWorkbench, SYSTEM},
    protocol,
    workbench::{self, Backend},
};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn every_dev_opening_has_executable_discovery_bootstrap() {
    let companies = companies::load_dev_companies().unwrap();
    assert_eq!(companies.len(), 12);
    for company in companies {
        let backend = PublicWorkbench::new(Path::new("unused-discovery-only"), &company);
        let opening = backend.opening();
        let rendered = format!("{SYSTEM}\n{opening}");
        for left in protocol::ACTION_NAMES {
            for right in protocol::ACTION_NAMES {
                assert!(
                    !rendered.contains(&format!("{left}/{right}")),
                    "{}: ambiguous action name",
                    company.id
                );
            }
        }
        let bootstrap = opening["discovery_actions"].clone();
        let parsed = protocol::parse_generation(&json!({"actions":bootstrap}).to_string());
        let batch = parsed
            .batch
            .expect("opening must supply valid discovery JSON");
        assert_eq!(batch.actions[0].action, "catalog");
        assert_eq!(batch.actions[1].action, "read");
        let mut session =
            workbench::Session::from_bodies(backend.clone(), &companies::starter_program(&company))
                .unwrap();
        let results = session.execute_batch_json(
            batch
                .actions
                .iter()
                .map(|a| serde_json::to_value(a).unwrap())
                .collect(),
        );
        assert_eq!(results.turn, 1);
        assert_eq!(results.candidate_revision, 0);
        assert!(
            results
                .results
                .iter()
                .all(|r| !r.to_string().contains("\"error\"")),
            "{}: {:?}",
            company.id,
            results.results
        );
        assert!(
            results
                .results
                .iter()
                .any(|r| r.to_string().contains("company/handbook"))
        );
        for resource in backend.discovery() {
            if resource.kind == "reference" {
                for left in protocol::ACTION_NAMES {
                    for right in protocol::ACTION_NAMES {
                        assert!(
                            !resource
                                .body
                                .to_string()
                                .contains(&format!("{left}/{right}")),
                            "{}: {}",
                            company.id,
                            resource.id
                        );
                    }
                }
            }
        }
        protocol::Transcript::new(SYSTEM, opening.to_string())
            .unwrap()
            .render()
            .unwrap();
    }
}

#[test]
fn unknown_action_rejects_entire_mixed_batch_and_consumes_one_generation() {
    let company = companies::load_dev_companies().unwrap().remove(0);
    let backend = PublicWorkbench::new(Path::new("unused-discovery-only"), &company);
    let mut session =
        workbench::Session::from_bodies(backend, &companies::starter_program(&company)).unwrap();
    let before = session.candidate().clone();
    for unknown in ["catalog/read", "test_connector/preview", "shell"] {
        let raw = json!({"actions":[{"action":"update_notes","arguments":{"content":"must not execute"}}, {"action":unknown,"arguments":{}}]}).to_string();
        let parsed = protocol::parse_generation(&raw);
        assert!(parsed.batch.is_none());
        assert_eq!(
            parsed.rejection,
            Some(protocol::RejectionReason::FormatError)
        );
        assert_eq!(
            parsed.rejection_results(),
            Some(json!([{"error":"FORMAT_ERROR","code":"UNKNOWN_ACTION"}]))
        );
        let prior_turn = session.turn();
        session.reject_generation(parsed.rejection.unwrap().as_str());
        assert_eq!(session.turn(), prior_turn + 1);
        assert_eq!(session.candidate(), &before);
        assert_eq!(session.candidate_revision(), 0);
        assert!(session.notes().is_empty());
        assert!(session.frozen_program().is_none());
        let mut transcript = protocol::Transcript::new(SYSTEM, "opening").unwrap();
        let results: Value = parsed.rejection_results().unwrap();
        transcript.push(parsed, results).unwrap();
        assert!(transcript.render().unwrap().user.contains("UNKNOWN_ACTION"));
    }
}

#[test]
fn public_schemas_and_action_parameters_are_catalogued_bounded_and_complete() {
    for company in companies::load_dev_companies().unwrap() {
        let backend = PublicWorkbench::new(Path::new("unused-discovery-only"), &company);
        let discovered = backend.discovery();
        let monolith = discovered
            .iter()
            .find(|r| r.id == "company/resources")
            .unwrap();
        let schemas: Vec<_> = discovered
            .iter()
            .filter(|r| r.id.starts_with("schemas/"))
            .collect();
        assert_eq!(
            schemas.len(),
            monolith.body["resources"].as_object().unwrap().len()
        );
        let mut session =
            workbench::Session::from_bodies(backend.clone(), &companies::starter_program(&company))
                .unwrap();
        let all_catalog =
            session.execute_batch_json(vec![json!({"action":"catalog","arguments":{}})]);
        assert!(
            all_catalog.results[0]["data"]["next_cursor"].is_null(),
            "{} full catalog must fit one result",
            company.id
        );
        for schema in &schemas {
            assert!(
                all_catalog.results[0]["data"]["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["id"] == schema.id)
            );
        }
        let catalog = session.execute_batch_json(vec![
            json!({"action":"catalog","arguments":{"kind":"schema"}}),
        ]);
        let data = &catalog.results[0]["data"];
        assert!(
            data["next_cursor"].is_null(),
            "schema catalog must fit one result"
        );
        for schema in &schemas {
            assert!(
                data["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["id"] == schema.id)
            );
            let resource = schema.body["resource"].as_str().unwrap();
            assert_eq!(monolith.body["resources"][resource], schema.id);
        }
        for resource in discovered
            .iter()
            .filter(|r| r.kind == "reference" || r.kind == "schema")
        {
            let mut session = workbench::Session::from_bodies(
                backend.clone(),
                &companies::starter_program(&company),
            )
            .unwrap();
            let mut cursor = Value::Null;
            let mut encoded = String::new();
            loop {
                let arguments = if cursor.is_null() {
                    json!({"id":resource.id})
                } else {
                    json!({"id":resource.id,"cursor":cursor})
                };
                let read = session
                    .execute_batch_json(vec![json!({"action":"read","arguments":arguments})]);
                assert_eq!(read.results[0]["status"], "OK", "{}", resource.id);
                assert!(
                    serde_json::to_vec(&read.results[0]).unwrap().len()
                        <= protocol::MAX_ACTION_RESULT_BYTES
                );
                let data = &read.results[0]["data"];
                if let Some(body) = data.get("body") {
                    assert!(data["next_cursor"].is_null(), "{}", resource.id);
                    assert_eq!(body, &resource.body, "{}", resource.id);
                    break;
                }
                assert_eq!(data["encoding"], "utf8-json", "{}", resource.id);
                encoded.push_str(data["chunk"].as_str().unwrap());
                cursor = data["next_cursor"].clone();
                if cursor.is_null() {
                    let body: Value = serde_json::from_str(&encoded).unwrap();
                    assert_eq!(body, resource.body, "{}", resource.id);
                    break;
                }
            }
        }
        let actions = discovered
            .iter()
            .find(|r| r.id == "reference/action-parameters")
            .unwrap();
        let keys: std::collections::BTreeSet<_> = actions
            .body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, protocol::ACTION_NAMES.iter().copied().collect());
    }
}
