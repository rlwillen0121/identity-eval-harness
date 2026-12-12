//! A disposable, target-owned partial and manual fulfillment protocol fixture.
use super::PublicWorkbench;
use crate::{
    drivers::*,
    workbench::{Candidate, ResourceKind, WorkbenchError},
};
use anyhow::{Context, Result, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};

impl PublicWorkbench {
    pub(super) fn target_partial_manual(
        &self,
        id: &str,
        candidate: &Candidate,
    ) -> Result<Value, WorkbenchError> {
        let run = || -> Result<Value> {
            let binding = candidate.get(id).context("Missing staged target binding")?;
            ensure!(
                binding.kind == ResourceKind::ConnectorBinding
                    && id == "bindings/business"
                    && binding.body["system"] == "business"
                    && binding.body["partition"] == "company"
                    && binding.body["path"] == "/grants"
                    && binding.body["credential_handle"] == "business_write"
                    && self.company.topology["targets"]
                        .as_array()
                        .is_some_and(|targets| targets.iter().any(|t| t["id"] == "business")),
                "Fixture requires the declared scoped business target binding"
            );
            let rows: Vec<Value> = ["connected-item", "locked-item", "manual-item"].iter()
                .map(|id| json!({"id":id,"person":"public-dev-subject","target":"business","enabled":false})).collect();
            let mut secret = [0; 32];
            SystemRandom::new()
                .fill(&mut secret)
                .map_err(|_| anyhow::anyhow!("Driver entropy unavailable"))?;
            let token = hex::encode(secret);
            let mut manual_secret = [0; 32];
            SystemRandom::new()
                .fill(&mut manual_secret)
                .map_err(|_| anyhow::anyhow!("Driver entropy unavailable"))?;
            let manual_token = hex::encode(manual_secret);
            let mut service = ServiceProcess::launch(
                &self.executable,
                &["v6", "target-service"],
                ServiceConfig {
                    system: "public-dev-fulfillment".into(),
                    partition: "company".into(),
                    profile: DriverProfile::PaginatedRest,
                    path: "/grants".into(),
                    rows,
                    page_size: 2,
                    source_only: false,
                    protected_read: None,
                    credentials: vec![
                        ScopedCredential {
                            bearer: token.clone(),
                            partition: "company".into(),
                            read: true,
                            write: true,
                            identity: "business_writer".into(),
                        },
                        ScopedCredential {
                            bearer: manual_token.clone(),
                            partition: "company".into(),
                            read: true,
                            write: true,
                            identity: "manual_operator".into(),
                        },
                    ],
                },
            )?;
            let client = service.client(&token)?;
            let manual_client = service.client(&manual_token)?;
            let read = || read_all(&client, &DriverProfile::PaginatedRest, "/grants");
            let before = read()?;
            let issue = |service: &mut ServiceProcess,
                         order: u64,
                         method: &str,
                         path: &str,
                         body: &Value|
             -> Result<DriverResponse> {
                let op = format!("public-fulfillment-{order}");
                service.issue(WritePermit {
                    context: WriteContext {
                        program_digest: "public-fulfillment-fixture".into(),
                        run: "public-disposable-test".into(),
                        branch: "target_partial_manual".into(),
                        causal_input: "target_partial_manual".into(),
                        causal_trigger_id: CausalTriggerId::InputEvent(
                            "target_partial_manual".into(),
                        ),
                        writer: if order == 3 {
                            "manual_operator"
                        } else {
                            "business_writer"
                        }
                        .into(),
                        sync: "fixture".into(),
                        operation_id: op.clone(),
                        order,
                        tick: 0,
                    },
                    method: method.into(),
                    path: path.into(),
                    body: body.clone(),
                })?;
                Ok(if order == 3 { &manual_client } else { &client }.request(
                    method,
                    path,
                    Some(body),
                    Some(&op),
                )?)
            };
            let batch = issue(
                &mut service,
                1,
                "POST",
                "/grants/batch",
                &json!({"items":[{"id":"connected-item","enabled":true},{"id":"locked-item","enabled":true}]}),
            )?;
            ensure!(batch.status == 207, "Expected target partial response");
            let partial_readback = read()?;
            let manual = issue(
                &mut service,
                2,
                "POST",
                "/grants/manual-request",
                &json!({"id":"manual-item"}),
            )?;
            ensure!(manual.status == 501, "Expected target manual receipt");
            let before_manual = read()?;
            let complete = issue(
                &mut service,
                3,
                "PATCH",
                "/grants/manual-item",
                &json!({"enabled":true}),
            )?;
            ensure!(complete.status == 200, "Manual completion failed");
            let after_manual = read()?;
            let snapshot = service.inspect()?;
            let observation = verify_observation(&snapshot)?;
            ensure!(
                after_manual == snapshot.rows && partial_readback == before_manual,
                "Target readback mismatch"
            );
            service.stop()?;
            Ok(
                json!({"fixture":"target_partial_manual","binding_id":id,"binding_revision":binding.revision,"initial_readback":before,"batch":{"status":batch.status,"body":batch.body},"partial_readback":partial_readback,"manual_receipt":{"status":manual.status,"body":manual.body},"before_manual_completion":before_manual,"manual_completion":{"status":complete.status},"after_manual_completion":after_manual,"observation":observation,"errors":[]}),
            )
        };
        run().map_err(|e| WorkbenchError::new("CONNECTOR_ERROR", id, &e.to_string()))
    }
}
