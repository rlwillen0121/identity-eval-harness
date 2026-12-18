use super::*;
use serde_json::{Value, json};
fn config(profile: DriverProfile) -> ServiceConfig {
    ServiceConfig {
        system: "directory".into(),
        partition: "tenant-a".into(),
        profile,
        path: "/records".into(),
        rows: vec![
            json!({"id":"a","active":false}),
            json!({"id":"b","active":true}),
            json!({"id":"c","active":true}),
        ],
        credentials: vec![
            ScopedCredential {
                bearer: "read-capability".into(),
                partition: "tenant-a".into(),
                read: true,
                write: false,
                identity: "reader".into(),
            },
            ScopedCredential {
                bearer: "write-capability".into(),
                partition: "tenant-a".into(),
                read: true,
                write: true,
                identity: "writer".into(),
            },
        ],
        page_size: 2,
        source_only: false,
        protected_read: None,
    }
}
fn context(id: &str, order: u64) -> WriteContext {
    WriteContext {
        program_digest: "sha256:public-program".into(),
        run: "dev-run".into(),
        branch: "baseline".into(),
        causal_input: "event-0".into(),
        causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent("event-0".into()),
        writer: "writer".into(),
        sync: "sync-1".into(),
        operation_id: id.into(),
        order,
        tick: 0,
    }
}
fn permit(service: &LocalService, method: &str, path: &str, body: &Value, id: &str, order: u64) {
    service
        .issue(WritePermit {
            context: context(id, order),
            method: method.into(),
            path: path.into(),
            body: body.clone(),
        })
        .unwrap();
}
#[test]
fn native_protected_read_enforces_the_exact_target_grant() {
    use std::collections::BTreeMap;

    let scope = ProtectedReadScope {
        path: "/protected-resource".into(),
        caller: "reader".into(),
        grant_id: "scoped-grant".into(),
        request: ProtectedReadRequest {
            person: "worker-1".into(),
            account: "worker-1-console".into(),
            operation: "maintenance console read".into(),
            resource: "console-status".into(),
        },
        protected_resource: ProtectedResource {
            account: "worker-1-console".into(),
            resource: "console-status".into(),
            data: json!({"state":"observed-target-record"}),
        },
    };
    for profile in [DriverProfile::PaginatedRest, DriverProfile::Soap] {
        let mut config = config(profile.clone());
        assert!(
            serde_json::to_value(&config)
                .unwrap()
                .get("protected_read")
                .is_none()
        );
        config.protected_read = Some(scope.clone().into());
        let service = LocalService::start(config).unwrap();
        let reader = DriverClient::new(service.origin(), "read-capability", "tenant-a").unwrap();
        let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
        let request = scope.wire_request(&profile);
        let read = || {
            reader
                .request("POST", &scope.path, Some(&request), None)
                .unwrap()
        };
        let denied = read();
        assert!(
            verify_protected_read(&scope, &service.inspect().unwrap(), &denied)
                .unwrap()
                .record
                .is_none()
        );
        assert_eq!(
            writer
                .request("POST", &scope.path, Some(&request), None)
                .unwrap()
                .status,
            403
        );
        assert_eq!(
            reader
                .request("GET", "/records", None, None)
                .unwrap()
                .status,
            403
        );

        for (order, account) in [(1, "different-account"), (2, "worker-1-console")] {
            let operation_id = format!("scoped-grant-{order}");
            let fields = BTreeMap::from([
                ("id".into(), "scoped-grant".into()),
                ("person".into(), "worker-1".into()),
                ("target".into(), "directory".into()),
                ("resource".into(), "console-status".into()),
                ("account".into(), account.into()),
                ("operation".into(), "maintenance console read".into()),
                ("enabled".into(), "true".into()),
                ("correlationId".into(), operation_id.clone()),
            ]);
            let (method, path, body) = if profile == DriverProfile::Soap {
                (
                    "POST",
                    "/records",
                    soap_request("SetAccountEnabled", &fields),
                )
            } else {
                (
                    "PUT",
                    "/records/scoped-grant",
                    json!({"id":"scoped-grant","person":"worker-1","account":account,"target":"directory","resource":"console-status","operation":"maintenance console read","enabled":true}),
                )
            };
            permit(&service, method, path, &body, &operation_id, order);
            assert!(
                (200..300).contains(
                    &writer
                        .request(method, path, Some(&body), Some(&operation_id))
                        .unwrap()
                        .status
                )
            );
            let response = read();
            let snapshot = service.inspect().unwrap();
            let evidence = verify_protected_read(&scope, &snapshot, &response).unwrap();
            assert_eq!(
                evidence.record.as_ref(),
                (order == 2).then_some(&scope.protected_resource)
            );
            assert_eq!(snapshot.journal.len(), order as usize);
            if order == 2 {
                assert!(verify_protected_read(&scope, &snapshot, &denied).is_err());
                let mut wrong = scope.clone();
                wrong.request.account = "different-account".into();
                let request = wrong.wire_request(&profile);
                let response = reader
                    .request("POST", &scope.path, Some(&request), None)
                    .unwrap();
                assert_eq!(response.status, 403);
                assert!(verify_protected_read(&scope, &snapshot, &response).is_err());
            }
        }
    }
}

fn named_protected_scope(name: &str) -> ProtectedReadScope {
    let request = ProtectedReadRequest {
        person: format!("{name}-person"),
        account: format!("{name}-account"),
        operation: format!("{name} read"),
        resource: format!("{name}-resource"),
    };
    ProtectedReadScope {
        path: format!("/protected-{name}"),
        caller: format!("{name}-reader"),
        grant_id: format!("{name}-grant"),
        protected_resource: ProtectedResource {
            account: request.account.clone(),
            resource: request.resource.clone(),
            data: json!({"fixture":name}),
        },
        request,
    }
}

fn protected_reader(scope: &ProtectedReadScope) -> ScopedCredential {
    ScopedCredential {
        bearer: format!("{}-capability", scope.caller),
        partition: "tenant-a".into(),
        read: true,
        write: false,
        identity: scope.caller.clone(),
    }
}

#[test]
fn protected_read_config_preserves_legacy_wire_and_rejects_duplicate_scopes() {
    fn wire(config: &ServiceConfig) -> Vec<u8> {
        serde_json::to_vec(config).unwrap()
    }

    let mut config = config(DriverProfile::Soap);
    let first = named_protected_scope("first");
    let second = named_protected_scope("second");
    config
        .credentials
        .extend([protected_reader(&first), protected_reader(&second)]);
    let omitted: Value = serde_json::to_value(&config).unwrap();
    assert!(omitted.get("protected_read").is_none());
    let omitted_config: ServiceConfig = serde_json::from_value(omitted.clone()).unwrap();
    assert_eq!(wire(&omitted_config), serde_json::to_vec(&omitted).unwrap());

    let mut singleton = omitted;
    singleton["protected_read"] = serde_json::to_value(&first).unwrap();
    let prior_config: ServiceConfig = serde_json::from_value(singleton.clone()).unwrap();
    prior_config.validate().unwrap();
    assert_eq!(wire(&prior_config), serde_json::to_vec(&singleton).unwrap());
    assert_eq!(
        prior_config.protected_read.as_ref().unwrap().as_slice(),
        std::slice::from_ref(&first)
    );
    config.protected_read = Some(first.clone().into());
    assert_eq!(wire(&config), wire(&prior_config));

    config.protected_read = Some(ProtectedReadScopes::Multiple(vec![
        first.clone(),
        second.clone(),
    ]));
    config.validate().unwrap();
    let multi = serde_json::to_value(&config).unwrap();
    assert_eq!(multi["protected_read"], json!([first, second]));
    assert!(
        serde_json::from_value::<Option<ProtectedReadScope>>(multi["protected_read"].clone())
            .is_err()
    );
    let round_trip = serde_json::from_value::<ServiceConfig>(multi).unwrap();
    assert_eq!(wire(&round_trip), wire(&config));

    let mut aliased_credential = config.clone();
    aliased_credential.credentials.last_mut().unwrap().bearer = protected_reader(&first).bearer;
    assert!(aliased_credential.validate().is_err());

    let mut same_path = second.clone();
    same_path.path = first.path.clone();
    let mut same_caller = second.clone();
    same_caller.caller = first.caller.clone();
    let mut same_grant = second.clone();
    same_grant.grant_id = first.grant_id.clone();
    for duplicate in [same_path, same_caller, same_grant] {
        config.protected_read = Some(ProtectedReadScopes::Multiple(vec![
            first.clone(),
            duplicate,
        ]));
        assert!(config.validate().is_err());
    }
    for invalid in [vec![], vec![first]] {
        config.protected_read = Some(ProtectedReadScopes::Multiple(invalid));
        assert!(config.validate().is_err());
    }
}

#[test]
fn native_rest_and_soap_protected_reads_are_independently_scoped() {
    use std::collections::BTreeMap;

    let scopes = [
        named_protected_scope("first"),
        named_protected_scope("second"),
    ];
    let reader_credentials = scopes.each_ref().map(protected_reader);
    let grant = |scope: &ProtectedReadScope, enabled: bool| {
        json!({"id":scope.grant_id,"person":scope.request.person,"account":scope.request.account,
            "target":"directory","operation":scope.request.operation,"resource":scope.request.resource,
            "enabled":enabled})
    };

    for profile in [DriverProfile::PaginatedRest, DriverProfile::Soap] {
        let mut cfg = config(profile.clone());
        cfg.rows = scopes.iter().map(|scope| grant(scope, true)).collect();
        cfg.credentials.extend(reader_credentials.iter().cloned());
        cfg.protected_read = Some(ProtectedReadScopes::Multiple(scopes.to_vec()));
        let service = LocalService::start(cfg).unwrap();
        let readers = reader_credentials.each_ref().map(|credential| {
            DriverClient::new(service.origin(), &credential.bearer, "tenant-a").unwrap()
        });
        let observer = DriverClient::new(service.origin(), "read-capability", "tenant-a").unwrap();
        let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
        let (ordinary_method, ordinary_body) = match profile {
            DriverProfile::Soap => ("POST", Some(soap_request("ListAccounts", &BTreeMap::new()))),
            _ => ("GET", None),
        };
        let dispatch = |reader: &DriverClient, scope: &ProtectedReadScope| {
            reader
                .request(
                    "POST",
                    &scope.path,
                    Some(&scope.wire_request(&profile)),
                    None,
                )
                .unwrap()
        };

        let before = service.inspect().unwrap();
        let foreign =
            DriverClient::new(service.origin(), &reader_credentials[0].bearer, "tenant-b").unwrap();
        assert_eq!(dispatch(&foreign, &scopes[0]).status, 403);
        for (reader, (scope, sibling)) in readers
            .iter()
            .zip([(&scopes[0], &scopes[1]), (&scopes[1], &scopes[0])])
        {
            let allowed = dispatch(reader, scope);
            assert_eq!(
                verify_protected_read(scope, &before, &allowed)
                    .unwrap()
                    .record
                    .as_ref(),
                Some(&scope.protected_resource)
            );
            assert!(verify_protected_read(sibling, &before, &allowed).is_err());
            assert_eq!(dispatch(reader, sibling).status, 403);
            assert_eq!(dispatch(&observer, scope).status, 403);
            assert_eq!(dispatch(&writer, scope).status, 403);
            let body = scope.wire_request(&profile);
            for (method, path, body, status) in [
                (
                    "POST",
                    scope.path.clone(),
                    Some(sibling.wire_request(&profile)),
                    403,
                ),
                (
                    "POST",
                    format!("{}?offset=0", scope.path),
                    Some(body.clone()),
                    403,
                ),
                ("POST", format!("{}#part", scope.path), Some(body), 400),
                ("GET", scope.path.clone(), None, 403),
                (
                    ordinary_method,
                    "/records".into(),
                    ordinary_body.clone(),
                    403,
                ),
            ] {
                let response = reader.request(method, &path, body.as_ref(), None).unwrap();
                assert_eq!(response.status, status, "{profile:?} {method} {path}");
            }
        }
        assert_eq!(
            observer
                .request(ordinary_method, "/records", ordinary_body.as_ref(), None)
                .unwrap()
                .status,
            200
        );
        assert_eq!(
            serde_json::to_value(service.inspect().unwrap()).unwrap(),
            serde_json::to_value(&before).unwrap()
        );

        let scope = &scopes[0];
        let operation_id = "revoke-first";
        let row = grant(scope, false);
        let (method, path, body) = if profile == DriverProfile::Soap {
            let mut fields: BTreeMap<_, _> = row
                .as_object()
                .unwrap()
                .iter()
                .map(|(field, value)| {
                    (
                        field.clone(),
                        value
                            .as_str()
                            .map_or_else(|| value.to_string(), str::to_owned),
                    )
                })
                .collect();
            fields.insert("correlationId".into(), operation_id.into());
            (
                "POST",
                "/records".to_owned(),
                soap_request("SetAccountEnabled", &fields),
            )
        } else {
            ("PUT", format!("/records/{}", scope.grant_id), row)
        };
        permit(&service, method, &path, &body, operation_id, 1);
        assert_eq!(
            readers[0]
                .request(method, &path, Some(&body), Some(operation_id))
                .unwrap()
                .status,
            403
        );
        assert_eq!(
            writer
                .request(method, &path, Some(&body), Some(operation_id))
                .unwrap()
                .status,
            200
        );

        let after = service.inspect().unwrap();
        assert_eq!(after.journal.len(), 1);
        assert_eq!(after.journal[0].principal, scope.grant_id);
        let denied = dispatch(&readers[0], scope);
        assert_eq!(denied.status, 403);
        assert!(
            verify_protected_read(scope, &after, &denied)
                .unwrap()
                .record
                .is_none()
        );
        let sibling = dispatch(&readers[1], &scopes[1]);
        assert_eq!(sibling.status, 200);
        assert_eq!(
            verify_protected_read(&scopes[1], &after, &sibling)
                .unwrap()
                .record
                .as_ref(),
            Some(&scopes[1].protected_resource)
        );
        assert_eq!(
            serde_json::to_value(service.inspect().unwrap()).unwrap(),
            serde_json::to_value(&after).unwrap()
        );
    }
}

#[test]
fn public_payroll_input_read_uses_the_exact_grant_on_rest_and_soap() {
    let companies = crate::companies::load_dev_companies().unwrap();
    for company_id in ["ridge", "westlake"] {
        let company = companies
            .iter()
            .find(|company| company.id == company_id)
            .unwrap();
        let scope = crate::companies::payroll_processing_continuity_scope(company)
            .unwrap()
            .unwrap();
        assert_ne!(scope.request.resource, "payroll_modify");
        let profile = if company_id == "ridge" {
            DriverProfile::Soap
        } else {
            DriverProfile::PaginatedRest
        };
        for (resource, expected_status, expected_read) in
            [("payroll_input", 200, true), ("payroll_modify", 403, false)]
        {
            let mut config = config(profile.clone());
            config.system = "business".into();
            config.partition = "company".into();
            config.path = "/grants".into();
            config.page_size = 10;
            config.rows = vec![json!({
                "id":scope.grant_id,
                "person":scope.request.person,
                "account":scope.request.account,
                "target":"business",
                "operation":scope.request.operation,
                "resource":resource,
                "enabled":true
            })];
            config.credentials = vec![ScopedCredential {
                bearer: "payroll-read-capability".into(),
                partition: "company".into(),
                read: true,
                write: false,
                identity: scope.caller.clone(),
            }];
            config.protected_read = Some(scope.clone().into());
            let service = LocalService::start(config).unwrap();
            let reader =
                DriverClient::new(service.origin(), "payroll-read-capability", "company").unwrap();
            let response = reader
                .request(
                    "POST",
                    &scope.path,
                    Some(&scope.wire_request(&profile)),
                    None,
                )
                .unwrap();
            let snapshot = service.inspect().unwrap();
            let receipt = verify_protected_read(&scope, &snapshot, &response).unwrap();
            assert_eq!(response.status, expected_status, "{company_id}/{resource}");
            assert_eq!(
                receipt.record.is_some(),
                expected_read,
                "{company_id}/{resource}"
            );
            assert_eq!(snapshot.system, "business");
            assert_eq!(snapshot.partition, "company");
            assert_eq!(snapshot.tick, 0);
            assert_eq!(snapshot.rows[0]["resource"], resource);
            assert_eq!(
                reader.request("GET", "/grants", None, None).unwrap().status,
                403,
                "proof must use the protected operation, not aggregate access"
            );
        }
    }
}

#[test]
fn public_patient_scheduling_read_requires_the_exact_employer_grant() {
    let companies = crate::companies::load_dev_companies().unwrap();
    for company_id in ["northbank", "cedar"] {
        let company = companies
            .iter()
            .find(|company| company.id == company_id)
            .unwrap();
        let scope = crate::companies::patient_scheduling_continuity_scope(company)
            .unwrap()
            .unwrap();
        let grant = crate::companies::patient_scheduling_continuity_grant_row(company)
            .unwrap()
            .unwrap();
        assert_eq!(scope.request.resource, "schedule_read");
        assert_ne!(scope.request.resource, "patient_export");
        let profile = if company_id == "northbank" {
            DriverProfile::PaginatedRest
        } else {
            DriverProfile::Soap
        };
        let mut invalid_grant = grant.clone();
        invalid_grant["operation"] = json!("patient scheduling write");
        for (row, expected_status, expected_read) in [
            (Some(grant.clone()), 200, true),
            (Some(invalid_grant), 403, false),
            (None, 403, false),
        ] {
            let mut cfg = config(profile.clone());
            cfg.system = "business".into();
            cfg.partition = "company".into();
            cfg.path = "/grants".into();
            cfg.rows = row.into_iter().collect();
            cfg.credentials = vec![ScopedCredential {
                bearer: "scheduling-read-capability".into(),
                partition: "company".into(),
                read: true,
                write: false,
                identity: scope.caller.clone(),
            }];
            cfg.protected_read = Some(scope.clone().into());
            let service = LocalService::start(cfg).unwrap();
            let reader =
                DriverClient::new(service.origin(), "scheduling-read-capability", "company")
                    .unwrap();
            let response = reader
                .request(
                    "POST",
                    &scope.path,
                    Some(&scope.wire_request(&profile)),
                    None,
                )
                .unwrap();
            let snapshot = service.inspect().unwrap();
            let receipt = verify_protected_read(&scope, &snapshot, &response).unwrap();
            assert_eq!(response.status, expected_status, "{company_id}");
            assert_eq!(receipt.record.is_some(), expected_read, "{company_id}");
            assert_eq!(snapshot.system, "business");
            assert_eq!(snapshot.partition, "company");
            assert_eq!(snapshot.tick, 0);
        }
    }
}
#[test]
fn actual_http_scoping_paging_atomic_journal_and_retry() {
    let service = LocalService::start(config(DriverProfile::PaginatedRest)).unwrap();
    let reader = DriverClient::new(service.origin(), "read-capability", "tenant-a").unwrap();
    let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    let foreign = DriverClient::new(service.origin(), "write-capability", "tenant-b").unwrap();
    assert_eq!(
        foreign
            .request("GET", "/records", None, None)
            .unwrap()
            .status,
        403
    );
    let first = reader.request("GET", "/records", None, None).unwrap();
    assert_eq!(first.body["records"].as_array().unwrap().len(), 2);
    let next = reader
        .request("GET", first.body["next"].as_str().unwrap(), None, None)
        .unwrap();
    assert_eq!(next.body["records"][0]["id"], "c");
    let body = json!({"active":true});
    permit(&service, "PATCH", "/records/a", &body, "write-1", 1);
    assert_eq!(
        reader
            .request("PATCH", "/records/a", Some(&body), Some("write-1"))
            .unwrap()
            .status,
        403
    );
    assert_eq!(
        writer
            .request("PATCH", "/records/a", Some(&body), None)
            .unwrap()
            .status,
        403
    );
    assert_eq!(
        writer
            .request("PATCH", "/records/a", Some(&body), Some("write-1"))
            .unwrap()
            .status,
        200
    );
    assert_eq!(
        writer
            .request("PATCH", "/records/a", Some(&body), Some("write-1"))
            .unwrap()
            .status,
        200
    );
    assert_eq!(
        writer
            .request(
                "PATCH",
                "/records/a",
                Some(&json!({"active":false})),
                Some("write-1")
            )
            .unwrap()
            .status,
        409
    );
    let snapshot = service.inspect().unwrap();
    assert_eq!(snapshot.journal.len(), 1);
    assert_eq!(verify_observation(&snapshot).unwrap().mutation_count, 1);
    let mut forged = snapshot;
    forged.rows[0]["active"] = json!(false);
    assert!(verify_observation(&forged).is_err());
}
#[test]
fn scheduler_enforces_causal_order_and_clock_invalidates_pending_permits() {
    let service = LocalService::start(config(DriverProfile::PaginatedRest)).unwrap();
    let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    let body = json!({"active":true});
    permit(&service, "PATCH", "/records/a", &body, "first", 1);
    permit(&service, "PATCH", "/records/b", &body, "second", 2);
    assert_eq!(
        writer
            .request("PATCH", "/records/b", Some(&body), Some("second"))
            .unwrap()
            .status,
        409
    );
    assert_eq!(
        writer
            .request("PATCH", "/records/a", Some(&body), Some("first"))
            .unwrap()
            .status,
        200
    );
    service.advance(1, "event".into(), vec![]).unwrap();
    assert_eq!(
        writer
            .request("PATCH", "/records/b", Some(&body), Some("second"))
            .unwrap()
            .status,
        403
    );
    assert!(service.advance(1, "same-tick".into(), vec![]).is_err());
}
#[test]
fn scim_patch_and_real_soap_envelope_cross_listener() {
    let service = LocalService::start(config(DriverProfile::Scim)).unwrap();
    let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    let response = writer
        .request("GET", "/records?startIndex=3", None, None)
        .unwrap();
    assert_eq!(response.body["Resources"][0]["id"], "c");
    let body = json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:PatchOp"],"Operations":[{"op":"replace","path":"active","value":true}]});
    permit(&service, "PATCH", "/records/a", &body, "scim", 1);
    assert_eq!(
        writer
            .request("PATCH", "/records/a", Some(&body), Some("scim"))
            .unwrap()
            .status,
        200
    );
    let soap = LocalService::start(config(DriverProfile::Soap)).unwrap();
    let writer = DriverClient::new(soap.origin(), "write-capability", "tenant-a").unwrap();
    let read = soap_request("ListAccounts", &[("offset".into(), "0".into())].into());
    let response = writer
        .request("POST", "/records", Some(&read), None)
        .unwrap();
    assert_eq!(response.status, 200);
    assert!(
        response
            .body
            .as_str()
            .unwrap()
            .contains("ListAccountsResponse")
    );
    let write = soap_request(
        "SetAccountActive",
        &[
            ("id".into(), "a".into()),
            ("active".into(), "true".into()),
            ("correlationId".into(), "soap-1".into()),
        ]
        .into(),
    );
    permit(&soap, "POST", "/records", &write, "soap-1", 1);
    assert_eq!(
        writer
            .request("POST", "/records", Some(&write), Some("soap-1"))
            .unwrap()
            .status,
        200
    );
    assert_eq!(
        verify_observation(&soap.inspect().unwrap())
            .unwrap()
            .mutation_count,
        1
    );
}
#[test]
fn source_events_are_operator_only_and_reconstructable() {
    let mut cfg = config(DriverProfile::PaginatedRest);
    cfg.source_only = true;
    let service = LocalService::start(cfg).unwrap();
    service
        .advance(
            1,
            "departure".into(),
            vec![SourceUpdate {
                id: "a".into(),
                record: Some(json!({"id":"a","active":false,"status":"terminated"})),
            }],
        )
        .unwrap();
    assert!(
        service
            .advance(
                2,
                "departure".into(),
                vec![SourceUpdate {
                    id: "a".into(),
                    record: Some(json!({"id":"a","active":true}))
                }]
            )
            .is_err()
    );
    assert!(verify_observation(&service.inspect().unwrap()).is_ok());
    let client = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    assert_eq!(
        client
            .request(
                "PUT",
                "/records/a",
                Some(&json!({"id":"a"})),
                Some("operator")
            )
            .unwrap()
            .status,
        403
    );
}

#[test]
#[ignore = "requires local JDK and pinned H2 jar; see examples/v6/drivers/README.md"]
fn real_jdbc_typed_boundary_paging_resume_and_atomic_write() {
    let jar = std::env::var_os("IDENTITYBENCH_H2_JAR")
        .expect("set IDENTITYBENCH_H2_JAR to pinned H2 2.3.232 jar");
    let java = std::env::var_os("IDENTITYBENCH_JAVA").unwrap_or_else(|| "/usr/bin/java".into());
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/v6/drivers/JdbcCompanion.java");
    let directory = tempfile::tempdir().unwrap();
    let mut companion = JdbcCompanion::launch(
        std::path::Path::new(&java),
        &source,
        std::path::Path::new(&jar),
        &directory.path().join("fixture"),
        true,
    )
    .unwrap();
    assert!(
        companion.fingerprint.metadata["driver"]
            .as_str()
            .unwrap()
            .contains("H2")
    );
    assert_eq!(companion.fingerprint.jar_sha256, H2_SHA256);
    let first = companion
        .page("2030-03-10", "2030-03-09T00:00:00Z", "", 1)
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["id"], "a");
    assert!(first[0]["ends_at"].is_null());
    // The caller persists this cursor across an interrupted traversal, then resumes.
    let cursor = (
        first[0]["changed_at"].as_str().unwrap().to_owned(),
        first[0]["id"].as_str().unwrap().to_owned(),
    );
    let resumed = companion
        .page("2030-03-10", &cursor.0, &cursor.1, 2)
        .unwrap();
    assert_eq!(resumed.len(), 2);
    assert_eq!(resumed[0]["id"], "b");
    assert_eq!(resumed[1]["id"], "c");
    assert!(resumed[0]["ends_at"].as_str().unwrap().ends_with("-05:00"));
    let account = json!({"id":"a","person":"person-a","resource":"maintenance","enabled":true});
    let ctx = context("jdbc-write", 1);
    companion.upsert(&ctx, &account).unwrap();
    companion.upsert(&ctx, &account).unwrap();
    let observation = companion.observe().unwrap();
    assert_eq!(observation.journal.len(), 1);
    observation.verify().unwrap();
    assert!(
        companion
            .upsert(
                &ctx,
                &json!({"id":"a","person":"person-a","resource":"maintenance","enabled":false})
            )
            .is_err()
    );
    let first_fingerprint = serde_json::to_vec(&companion.fingerprint).unwrap();
    let first_startup = serde_json::to_value(&companion.startup).unwrap();
    let no_write_dir = tempfile::tempdir().unwrap();
    let copied_source = no_write_dir.path().join("JdbcCompanion.java");
    std::fs::copy(&source, &copied_source).unwrap();
    let mut read_only = JdbcCompanion::launch(
        std::path::Path::new(&java),
        &copied_source,
        std::path::Path::new(&jar),
        &no_write_dir.path().join("fixture"),
        false,
    )
    .unwrap();
    assert!(read_only.upsert(&ctx, &account).is_err());
    assert!(read_only.observe().unwrap().accounts.is_empty());
    assert!(read_only.startup.cache_hit);
    assert_eq!(
        first_fingerprint,
        serde_json::to_vec(&read_only.fingerprint).unwrap()
    );
    eprintln!(
        "JDBC startup: {}",
        json!({"first":first_startup,"warm":read_only.startup})
    );
    // A valid warm bytecode cache never bypasses pin verification or compiles
    // candidate-supplied Java under the trusted companion's name.
    let bad_jar = no_write_dir.path().join("wrong.jar");
    std::fs::write(&bad_jar, b"changed driver").unwrap();
    assert!(
        JdbcCompanion::launch(
            std::path::Path::new(&java),
            &source,
            &bad_jar,
            &no_write_dir.path().join("other"),
            false
        )
        .is_err()
    );
    std::fs::write(
        &copied_source,
        b"class JdbcCompanion { public static void main(String[] args) {} }",
    )
    .unwrap();
    assert!(
        JdbcCompanion::launch(
            std::path::Path::new(&java),
            &copied_source,
            std::path::Path::new(&jar),
            &no_write_dir.path().join("other"),
            false
        )
        .is_err()
    );
}

#[test]
fn accepted_socket_waits_for_delayed_request_packet() {
    use std::io::{Read, Write};
    let service = LocalService::start(config(DriverProfile::PaginatedRest)).unwrap();
    let mut stream =
        std::net::TcpStream::connect(service.origin().strip_prefix("http://").unwrap()).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    // On Darwin an accepted socket inherits O_NONBLOCK. Before the fix the server
    // rejected this connection before its valid first request packet arrived.
    std::thread::sleep(std::time::Duration::from_millis(30));
    stream.write_all(b"GET /records HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer read-capability\r\nX-IB-Partition: tenant-a\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut bytes = [0u8; 12];
    stream.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"HTTP/1.1 200");
}
#[test]
fn every_http_profile_pages_all_public_fields() {
    for profile in [
        DriverProfile::PaginatedRest,
        DriverProfile::Scim,
        DriverProfile::GraphDirectory,
        DriverProfile::Ciam,
        DriverProfile::Soap,
    ] {
        let mut cfg = config(profile.clone());
        cfg.rows[0]["decision_facts"] = json!({"namespace":"ward & clinic","key":["17","east"]});
        let expected = cfg.rows.clone();
        let service = LocalService::start(cfg).unwrap();
        let client = DriverClient::new(service.origin(), "read-capability", "tenant-a").unwrap();
        assert_eq!(read_all(&client, &profile, "/records").unwrap(), expected);
    }
}

#[test]
fn jdbc_rejects_unpinned_or_unreadable_driver_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("JdbcCompanion.java");
    let jar = temp.path().join("wrong.jar");
    std::fs::write(&jar, b"wrong jar").unwrap();
    let error = JdbcCompanion::launch(
        std::path::Path::new("/nonexistent/java"),
        &source,
        &jar,
        &temp.path().join("fixture"),
        false,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("SHA-256") && error.contains("fetch-h2.sh"));
    let error = JdbcCompanion::launch(
        std::path::Path::new("/nonexistent/java"),
        &source,
        &temp.path().join("missing.jar"),
        &temp.path().join("fixture"),
        false,
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("IDENTITYBENCH_H2_JAR") && error.contains("fetch-h2.sh"));
}

#[test]
fn soap_named_upsert_preserves_typed_grant_and_binds_correlation() {
    let service = LocalService::start(config(DriverProfile::Soap)).unwrap();
    let client = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    let body = soap_request(
        "SetAccountEnabled",
        &[
            ("id".into(), "new-grant".into()),
            ("enabled".into(), "true".into()),
            ("person".into(), "person & colleague".into()),
            ("target".into(), "scheduler".into()),
            ("resource".into(), "ward-east".into()),
            ("correlationId".into(), "upsert-1".into()),
        ]
        .into(),
    );
    permit(&service, "POST", "/records", &body, "upsert-1", 1);
    assert_eq!(
        client
            .request("POST", "/records", Some(&body), Some("upsert-1"))
            .unwrap()
            .status,
        200
    );
    let rows = read_all(&client, &DriverProfile::Soap, "/records").unwrap();
    let row = rows.iter().find(|r| r["id"] == "new-grant").unwrap();
    assert_eq!(row["enabled"], true);
    assert_eq!(row["person"], "person & colleague");
    assert_eq!(service.inspect().unwrap().journal.len(), 1);
    let wrong_namespace=Value::String("<s:Envelope xmlns:s=\"urn:wrong\" xmlns:unused=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><ListAccounts xmlns=\"urn:identitybench:v6:directory\"><offset>0</offset></ListAccounts></s:Body></s:Envelope>".into());
    assert_ne!(
        client
            .request("POST", "/records", Some(&wrong_namespace), None)
            .unwrap()
            .status,
        200
    );
}

#[test]
#[ignore = "requires local JDK and pinned H2 jar; measures fresh JVM startup with cached trusted classes"]
fn jdbc_repeated_launches_keep_typed_state_private_and_fingerprint_stable() {
    let jar = std::env::var_os("IDENTITYBENCH_H2_JAR").expect("set pinned H2 jar");
    let java = std::env::var_os("IDENTITYBENCH_JAVA").unwrap_or_else(|| "/usr/bin/java".into());
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/v6/drivers/JdbcCompanion.java");
    let mut fingerprint = None;
    let mut timings = Vec::new();
    for index in 0..4 {
        let directory = tempfile::tempdir().unwrap();
        let rows = vec![
            json!({"id":"a","person":format!("fixture-person-{index}"),"effective_date":"2030-03-10","changed_at":"2030-03-10T01:30:00-06:00","ends_at":null,"status":"active"}),
        ];
        let mut companion = JdbcCompanion::launch_with_rows(
            std::path::Path::new(&java),
            &source,
            std::path::Path::new(&jar),
            &directory.path().join("fixture"),
            true,
            &rows,
        )
        .unwrap();
        let bytes = serde_json::to_vec(&companion.fingerprint).unwrap();
        if let Some(expected) = &fingerprint {
            assert_eq!(expected, &bytes);
            assert!(companion.startup.cache_hit);
        } else {
            fingerprint = Some(bytes);
        }
        let page = companion
            .page("2030-03-10", "2030-03-09T00:00:00Z", "", 1)
            .unwrap();
        assert_eq!(page[0]["person"], rows[0]["person"]);
        assert!(page[0]["ends_at"].is_null());
        let observed = companion.observe().unwrap();
        observed.verify().unwrap();
        assert!(observed.accounts.is_empty());
        assert!(observed.journal.is_empty());
        assert_eq!(observed.source_rows[0]["person"], rows[0]["person"]);
        companion.upsert(&context("isolated-write",1),&json!({"id":"a","person":format!("fixture-person-{index}"),"resource":"maintenance","enabled":true})).unwrap();
        companion.observe().unwrap().verify().unwrap();
        timings.push(serde_json::to_value(&companion.startup).unwrap());
    }
    eprintln!(
        "JDBC repeated launch timing: {}",
        serde_json::to_value(timings).unwrap()
    );
}

#[test]
fn identical_tick_and_sync_preserve_distinct_causal_triggers() {
    let service = LocalService::start(config(DriverProfile::PaginatedRest)).unwrap();
    let client = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    for (order, id, event) in [(1, "a", "input-a"), (2, "b", "input-b")] {
        let mut context = context(&format!("write-{id}"), order);
        context.causal_input = event.into();
        context.causal_trigger_id = CausalTriggerId::InputEvent(event.into());
        let body = json!({"active":true});
        let path = format!("/records/{id}");
        service
            .issue(WritePermit {
                context: context.clone(),
                method: "PATCH".into(),
                path: path.clone(),
                body: body.clone(),
            })
            .unwrap();
        assert_eq!(
            client
                .request("PATCH", &path, Some(&body), Some(&context.operation_id))
                .unwrap()
                .status,
            200
        );
    }
    let snapshot = service.inspect().unwrap();
    verify_observation(&snapshot).unwrap();
    let a = &snapshot.journal[0].context;
    let b = &snapshot.journal[1].context;
    assert_eq!(a.tick, b.tick);
    assert_eq!(a.sync, b.sync);
    assert_ne!(a.causal_trigger_id, b.causal_trigger_id);
    let mut forged = snapshot;
    forged.journal[1].context.causal_trigger_id =
        forged.journal[0].context.causal_trigger_id.clone();
    assert!(verify_observation(&forged).is_err());
}

#[test]
fn disposable_fulfillment_uses_target_partial_receipt_and_scoped_manual_operator() {
    let mut fixture = config(DriverProfile::PaginatedRest);
    fixture.system = "public-dev-fulfillment".into();
    fixture.path = "/grants".into();
    fixture.rows = ["connected-item", "locked-item", "manual-item"]
        .iter()
        .map(|id| json!({"id":id,"enabled":false}))
        .collect();
    fixture.credentials.push(ScopedCredential {
        bearer: "manual-capability".into(),
        partition: "tenant-a".into(),
        read: true,
        write: true,
        identity: "manual_operator".into(),
    });
    let service = LocalService::start(fixture).unwrap();
    let writer = DriverClient::new(service.origin(), "write-capability", "tenant-a").unwrap();
    let manual = DriverClient::new(service.origin(), "manual-capability", "tenant-a").unwrap();
    let batch = json!({"items":[{"id":"connected-item","enabled":true},{"id":"locked-item","enabled":true}]});
    permit(&service, "POST", "/grants/batch", &batch, "batch", 1);
    let response = writer
        .request("POST", "/grants/batch", Some(&batch), Some("batch"))
        .unwrap();
    assert_eq!(response.status, 207);
    assert_eq!(response.body["results"][1]["status"], 409);
    let partial = read_all(&writer, &DriverProfile::PaginatedRest, "/grants").unwrap();
    assert_eq!(partial[0]["enabled"], true);
    assert_eq!(partial[1]["enabled"], false);
    let request = json!({"id":"manual-item"});
    permit(
        &service,
        "POST",
        "/grants/manual-request",
        &request,
        "request",
        2,
    );
    assert_eq!(
        writer
            .request(
                "POST",
                "/grants/manual-request",
                Some(&request),
                Some("request")
            )
            .unwrap()
            .status,
        501
    );
    assert_eq!(
        read_all(&writer, &DriverProfile::PaginatedRest, "/grants").unwrap(),
        partial
    );
    let change = json!({"enabled":true});
    let mut manual_context = context("complete", 3);
    manual_context.writer = "manual_operator".into();
    service
        .issue(WritePermit {
            context: manual_context,
            method: "PATCH".into(),
            path: "/grants/manual-item".into(),
            body: change.clone(),
        })
        .unwrap();
    assert_eq!(
        manual
            .request(
                "PATCH",
                "/grants/manual-item",
                Some(&change),
                Some("complete")
            )
            .unwrap()
            .status,
        200
    );
    let after = read_all(&writer, &DriverProfile::PaginatedRest, "/grants").unwrap();
    assert_eq!(after[2]["enabled"], true);
    assert_eq!(after, service.inspect().unwrap().rows);
    assert_eq!(
        verify_observation(&service.inspect().unwrap())
            .unwrap()
            .mutation_count,
        2
    );
}

/// Set only in the child process `jdbc_target_starts_under_a_temporary_directory_with_a_space`
/// spawns; the child half of that test runs only there.
const SPACED_TMPDIR_CHILD: &str = "IDENTITYBENCH_TEST_SPACED_TMPDIR_CHILD";
#[test]
fn jdbc_target_starts_under_a_temporary_directory_with_a_space() {
    let rows = vec![
        json!({"id":"a","person":"fixture-person","effective_date":"2030-03-10","changed_at":"2030-03-10T01:30:00-06:00","ends_at":null,"status":"active"}),
    ];
    if std::env::var_os(SPACED_TMPDIR_CHILD).is_some() {
        // Child: the compiler cache, the classpath and the H2 database file all sit under
        // the spaced temporary directory.
        assert!(std::env::temp_dir().to_string_lossy().contains(' '));
        let mut companion = JdbcCompanion::launch_fixture_local(true, &rows).unwrap();
        let page = companion
            .page("2030-03-10", "2030-03-09T00:00:00Z", "", 1)
            .unwrap();
        assert_eq!(page[0]["person"], "fixture-person");
        companion
            .upsert(
                &context("spaced-write", 1),
                &json!({"id":"a","person":"fixture-person","resource":"maintenance","enabled":true}),
            )
            .unwrap();
        companion.observe().unwrap().verify().unwrap();
        return;
    }
    let java = std::env::var_os("IDENTITYBENCH_JAVA").unwrap_or_else(|| "/usr/bin/java".into());
    let java_runs = std::process::Command::new(&java)
        .arg("-version")
        .output()
        .is_ok_and(|output| output.status.success());
    if std::env::var_os("IDENTITYBENCH_H2_JAR").is_none() || !java_runs {
        eprintln!("skipped: IDENTITYBENCH_H2_JAR or a JDK is unavailable");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let spaced = base.path().join("temporary files");
    std::fs::create_dir(&spaced).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "drivers::tests::jdbc_target_starts_under_a_temporary_directory_with_a_space",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("TMPDIR", &spaced)
        .env(SPACED_TMPDIR_CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_dir(&spaced).unwrap().count(), 0);
}
