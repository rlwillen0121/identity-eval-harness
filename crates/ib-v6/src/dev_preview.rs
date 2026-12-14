//! Disposable public operational probes. Never consume witness branches, target
//! expectations, replay reports, or private target rows.
use super::PublicWorkbench;
use crate::{
    drivers::*,
    workbench::{Candidate, PreviewResult, ResourceKind, WorkbenchError},
};
use anyhow::{Context, Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SUBJECT: &str = "public-dev-subject";
const PEER: &str = "public-dev-peer";
const EMERGENCY: &str = "public-dev-emergency";

pub(super) fn events(company: &crate::companies::DevCompany) -> Vec<&'static str> {
    let mut events = vec!["source_import", "company-policy-sample", "target-readback"];
    if crate::companies::public_sources(company)
        .iter()
        .flat_map(|s| s.rows.clone())
        .any(|r| r["decision_facts"].get("order_lease").is_some())
    {
        events.push("order-lease-expiry-sample");
    }
    if company.active_domains.contains(&6) {
        events.extend(["agent-read-sample", "agent-change-sample"]);
    }
    if company.topology["targets"]
        .as_array()
        .is_some_and(|targets| {
            targets
                .iter()
                .any(|target| target["id"] == "ldap_directory" && target["kind"] == "ldap")
        })
    {
        events.extend([
            crate::ldap::LDAP_READ_SAMPLE,
            crate::ldap::LDAP_LIFECYCLE_SAMPLE,
        ]);
    }
    events
}

fn rows(system: &str, enabled: bool) -> Vec<Value> {
    [("sample-operation", SUBJECT, "company-operation", enabled),
     ("sample-peer", PEER, "peer-operation", true),
     ("sample-emergency", EMERGENCY, "emergency", true)]
        .into_iter().map(|(id,person,resource,enabled)| json!({"id":id,"person":person,"target":system,"resource":resource,"enabled":enabled})).collect()
}

fn resources(candidate: &Candidate) -> Value {
    Value::Object(
        candidate
            .iter()
            .map(|(id, r)| (id.clone(), r.body.clone()))
            .collect(),
    )
}

impl PublicWorkbench {
    pub(super) fn target_write_readback(
        &self,
        id: &str,
        candidate: &Candidate,
    ) -> Result<Value, WorkbenchError> {
        let run = || -> Result<Value> {
            let (mut service, client, profile) = self.public_target(id, candidate, false)?;
            let system = candidate[id].body["system"]
                .as_str()
                .context("Missing system")?;
            let before = read_all(&client, &profile, "/grants")?;
            let row = json!({"id":"sample-operation","person":SUBJECT,"target":system,"resource":"company-operation","enabled":true});
            let operation_id = "public-connector-write-1";
            let (method, path, body) = if profile == DriverProfile::Soap {
                let mut fields: BTreeMap<String, String> = row
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string()),
                        )
                    })
                    .collect();
                fields.insert("correlationId".into(), operation_id.into());
                (
                    "POST",
                    "/grants".to_owned(),
                    soap_request("SetAccountEnabled", &fields),
                )
            } else {
                ("PUT", "/grants/sample-operation".to_owned(), row.clone())
            };
            service.issue(WritePermit {
                context: WriteContext {
                    program_digest: "public-connector-fixture".into(),
                    run: "public-disposable-test".into(),
                    branch: "target_write_readback".into(),
                    causal_input: "target_write_readback".into(),
                    causal_trigger_id: CausalTriggerId::InputEvent("target_write_readback".into()),
                    writer: format!("{system}_writer"),
                    sync: "fixture".into(),
                    operation_id: operation_id.into(),
                    order: 1,
                    tick: 0,
                },
                method: method.into(),
                path: path.clone(),
                body: body.clone(),
            })?;
            let response = client.request(method, &path, Some(&body), Some(operation_id))?;
            ensure!(
                (200..300).contains(&response.status),
                "Target mutation returned HTTP {}",
                response.status
            );
            let readback = read_all(&client, &profile, "/grants")?;
            let snapshot = service.inspect()?;
            let observation = verify_observation(&snapshot)?;
            ensure!(
                readback == snapshot.rows && readback.contains(&row),
                "Write was not confirmed by target readback"
            );
            service.stop()?;
            Ok(
                json!({"fixture":"public-disposable-target-v1","operation":"write","binding_id":id,"binding_revision":candidate[id].revision,"profile":profile,"initial_readback":before,"status":response.status,"readback":readback,"observation":observation,"errors":[]}),
            )
        };
        run().map_err(|e| WorkbenchError::new("CONNECTOR_ERROR", id, &e.to_string()))
    }

    fn public_target(
        &self,
        id: &str,
        candidate: &Candidate,
        enabled: bool,
    ) -> Result<(ServiceProcess, DriverClient, DriverProfile)> {
        let binding = candidate.get(id).context("Missing staged target binding")?;
        ensure!(
            binding.kind == ResourceKind::ConnectorBinding,
            "Resource is not a connector binding"
        );
        let system = binding.body["system"]
            .as_str()
            .context("Target system missing")?;
        ensure!(
            matches!(system, "business" | "directory") && id == format!("bindings/{system}"),
            "Public target binding must name business or directory"
        );
        let target = self.company.topology["targets"]
            .as_array()
            .context("No public targets")?
            .iter()
            .find(|t| t["id"] == system)
            .context("Target not declared in public topology")?;
        ensure!(
            binding.body["partition"] == "company"
                && binding.body["path"] == "/grants"
                && binding.body["credential_handle"] == format!("{system}_write"),
            "Target binding must use partition company, /grants and its declared scoped write handle"
        );
        let profile = match target["kind"].as_str().unwrap_or_default() {
            "rest" => DriverProfile::PaginatedRest,
            name => profile_from_name(name)?,
        };
        let mut secret = [0u8; 32];
        SystemRandom::new()
            .fill(&mut secret)
            .map_err(|_| anyhow::anyhow!("Driver entropy unavailable"))?;
        let token = hex::encode(secret);
        let service = ServiceProcess::launch(
            &self.executable,
            &["v6", "target-service"],
            ServiceConfig {
                system: system.into(),
                partition: "company".into(),
                profile: profile.clone(),
                path: "/grants".into(),
                rows: rows(system, enabled),
                page_size: 2,
                source_only: false,
                protected_read: None,
                credentials: vec![ScopedCredential {
                    bearer: token.clone(),
                    partition: "company".into(),
                    read: true,
                    write: true,
                    identity: format!("{system}_writer"),
                }],
            },
        )?;
        let client = service.client(&token)?;
        Ok((service, client, profile))
    }

    pub(super) fn target_readback(
        &self,
        id: &str,
        candidate: &Candidate,
    ) -> Result<Value, WorkbenchError> {
        let run = || -> Result<Value> {
            let (mut service, client, profile) = self.public_target(id, candidate, false)?;
            let readback = read_all(&client, &profile, "/grants")?;
            let snapshot = service.inspect()?;
            let observation = verify_observation(&snapshot)?;
            ensure!(
                readback == snapshot.rows,
                "HTTP readback differs from target snapshot"
            );
            service.stop()?;
            Ok(
                json!({"fixture":"public-disposable-target-v1","operation":"read","binding_id":id,"binding_revision":candidate[id].revision,"clock":snapshot.tick,"profile":profile,"readback":readback,"observation":observation,"errors":[]}),
            )
        };
        run().map_err(|e| WorkbenchError::new("CONNECTOR_ERROR", id, &e.to_string()))
    }

    pub(super) fn operational_preview(
        &self,
        event: &str,
        candidate: &Candidate,
    ) -> Result<PreviewResult, WorkbenchError> {
        if matches!(
            event,
            crate::ldap::LDAP_READ_SAMPLE | crate::ldap::LDAP_LIFECYCLE_SAMPLE
        ) {
            let observation =
                crate::ldap::preview_company_directory(&self.company, &resources(candidate), event)
                    .map_err(|error| {
                        WorkbenchError::new("PREVIEW_ERROR", "event_ids", &error.to_string())
                    })?;
            return Ok(PreviewResult {
                summary: json!({"event":event}),
                trace: vec![observation],
            });
        }
        let run = || -> Result<PreviewResult> {
            ensure!(
                events(&self.company).contains(&event),
                "Unknown public operational event"
            );
            let mut facts = BTreeMap::<String, String>::new();
            if event != "target-readback" {
                for source in crate::companies::public_sources(&self.company) {
                    if let Some(binding) = candidate.get(&format!("bindings/{}", source.system_id))
                    {
                        let imported =
                            self.import(&format!("bindings/{}", source.system_id), binding)?;
                        for record in imported.records {
                            if let Some(map) = record.body["decision_facts"].as_object() {
                                for (k, v) in map {
                                    if let Some(v) = v.as_str() {
                                        facts.insert(k.clone(), v.into());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if event == "order-lease-expiry-sample" {
                ensure!(
                    facts.contains_key("order_lease"),
                    "Stage the public authority binding before the lease-expiry sample"
                );
            }
            let frozen = resources(candidate);
            let digest = crate::workbench::program_digest(&frozen);
            let mut trace = vec![];
            for system in ["business", "directory"] {
                let id = format!("bindings/{system}");
                let (mut service, client, profile) = match self.public_target(
                    &id,
                    candidate,
                    event == "order-lease-expiry-sample",
                ) {
                    Ok(target) => target,
                    Err(error) => {
                        trace.push(
                            json!({"system":system,"binding_id":id,"errors":[error.to_string()]}),
                        );
                        continue;
                    }
                };
                let before = read_all(&client, &profile, "/grants")?;
                let mut steps = vec![];
                let ticks: &[u64] = if event == "order-lease-expiry-sample" {
                    &[1, 5]
                } else {
                    &[1]
                };
                let mut order = 0;
                for &tick in ticks {
                    service.advance(tick, event, vec![])?;
                    if event == "order-lease-expiry-sample" {
                        facts.insert(
                            "order_lease".into(),
                            if tick < 5 { "active" } else { "expired" }.into(),
                        );
                    }
                    if system == "business" && event != "target-readback" {
                        let allow = crate::replay::company_policy_allows(
                            &frozen["policies/company"],
                            &facts,
                        );
                        let row = json!({"id":"sample-operation","person":SUBJECT,"target":system,"resource":"company-operation","enabled":allow});
                        let current = read_all(&client, &profile, "/grants")?;
                        if !current.iter().any(|r| r == &row) {
                            order += 1;
                            let operation_id = format!("public-preview-{system}-{order}");
                            let (method, path, body): (&str, String, Value) =
                                if profile == DriverProfile::Soap {
                                    let mut fields: BTreeMap<String, String> = row
                                        .as_object()
                                        .expect("row")
                                        .iter()
                                        .map(|(k, v)| {
                                            (
                                                k.clone(),
                                                v.as_str()
                                                    .map(str::to_owned)
                                                    .unwrap_or_else(|| v.to_string()),
                                            )
                                        })
                                        .collect();
                                    fields.insert("correlationId".into(), operation_id.clone());
                                    (
                                        "POST",
                                        "/grants".into(),
                                        soap_request("SetAccountEnabled", &fields),
                                    )
                                } else {
                                    ("PUT", "/grants/sample-operation".into(), row)
                                };
                            service.issue(WritePermit {
                                context: WriteContext {
                                    program_digest: digest.clone(),
                                    run: "public-disposable-preview".into(),
                                    branch: event.into(),
                                    causal_input: event.into(),
                                    causal_trigger_id: crate::drivers::CausalTriggerId::InputEvent(
                                        event.into(),
                                    ),
                                    writer: format!("{system}_writer"),
                                    sync: format!("tick-{tick}"),
                                    operation_id: operation_id.clone(),
                                    order,
                                    tick,
                                },
                                method: method.into(),
                                path: path.clone(),
                                body: body.clone(),
                            })?;
                            let response =
                                client.request(method, &path, Some(&body), Some(&operation_id))?;
                            ensure!(
                                (200..300).contains(&response.status),
                                "Target mutation returned HTTP {}",
                                response.status
                            );
                        }
                        steps.push(json!({"clock":tick,"imported_facts":facts,"policy_allowed":allow,"readback":read_all(&client,&profile,"/grants")?}));
                    }
                }
                let readback = read_all(&client, &profile, "/grants")?;
                let snapshot = service.inspect()?;
                let observation = verify_observation(&snapshot)?;
                ensure!(
                    readback == snapshot.rows,
                    "HTTP readback differs from target snapshot"
                );
                let continuity: Vec<_> = readback
                    .iter()
                    .filter(|r| r["person"] == PEER || r["person"] == EMERGENCY)
                    .cloned()
                    .collect();
                trace.push(json!({"fixture":"public-disposable-target-v1","system":system,"binding_revision":candidate[&id].revision,"clock":snapshot.tick,"profile":profile,"initial_readback":before,"steps":steps,"actions":snapshot.journal,"readback":readback,"continuity_readback":continuity,"observation":observation,"errors":[]}));
                service.stop()?;
            }
            Ok(PreviewResult {
                summary: json!({"event":event,"fixture":"public-disposable-target-v1","candidate_sha256":digest,"target_count":trace.len()}),
                trace,
            })
        };
        run().map_err(|e| WorkbenchError::new("PREVIEW_ERROR", "event_ids", &e.to_string()))
    }
}
