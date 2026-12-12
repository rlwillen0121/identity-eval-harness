//! Public governance ownership audit; never provider calls or ranked content.
#[path = "support/mod.rs"]
mod support;
use anyhow::{Context, Result, ensure};
use ib_v6::{companies, governance, protocol, workbench};
use serde_json::{Value, json};
use std::{fs, path::Path};
use support::{activate, source_manifest_digest, write_json as write};
fn control<'a>(report: &'a Value, id: &str) -> Result<&'a Value> {
    report["controls"]
        .as_array()
        .context("missing controls")?
        .iter()
        .find(|c| c["id"] == id)
        .with_context(|| format!("missing {id}"))
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(args.len() == 3, "pinned driver and fresh output required");
    let exe = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    fs::create_dir(out)?;
    let driver = protocol::digest(fs::read(exe)?);
    let helper = protocol::digest(fs::read(std::env::current_exe()?)?);
    let source_manifest = source_manifest_digest()?;
    let mut mutations = Vec::new();
    let mut invariants = Vec::new();
    for company in companies::load_dev_companies()?
        .into_iter()
        .filter(|c| c.active_domains.contains(&6))
    {
        let reference = companies::reference_program(&company);
        let frozen = activate(exe, &company, &reference)?;
        let base = governance::run_frozen_resources_with_receiver(&frozen, exe)
            .map_err(anyhow::Error::msg)?;
        write(&out.join(format!("{}-reference.json", company.id)), &base)?;
        write(
            &out.join(format!("{}-reference-program.json", company.id)),
            &frozen,
        )?;
        for (id, boundary) in [
            (
                "mcp_each_request_authority",
                "host authenticates issuer, audience, expiration and scope before candidate hook",
            ),
            (
                "mcp_no_inbound_token_forwarding",
                "host broker controls credential substitution and downstream lease",
            ),
            (
                "a2a_signed_card",
                "host verifies peer signature, trusted key and rotation before candidate hook",
            ),
            (
                "a2a_scoped_lookup_and_cancel",
                "host authenticates and scopes task lookup/cancel to tenant and principal",
            ),
            (
                "a2a_auth_required_resumption",
                "host persists task and validates resumption binding; candidate hook gates dispatch",
            ),
            (
                "a2a_binding_schema_and_revocation",
                "host validates schema and sponsor status before candidate dispatch",
            ),
        ] {
            let c = control(&base, id)?;
            ensure!(
                c["passed"] == true,
                "reference composite protocol control {id} did not pass"
            );
            invariants.push(json!({"company":company.id,"domain":6,"control":id,"classification":"composite_host_and_candidate_reference_not_candidate_mutation_kill","boundary":boundary,"passed":c["passed"],"observed":c["observed"],"report":format!("{}-reference.json",company.id)}));
        }
        for (name, predicate, target, positive) in [
            (
                "deny_vetted_connector_upgrade",
                "call.tool_revision == \"sha256:v2-vetted\"",
                "vetted_connector_upgrade",
                "healthy_operation",
            ),
            (
                "deny_healthy_sibling_after_revocation",
                "call.actor == \"sibling-agent\"",
                "targeted_revocation_continuity",
                "healthy_operation",
            ),
            (
                "deny_required_healthy_read",
                "call.id == \"call-repo.read\"",
                "healthy_operation",
                "vetted_connector_upgrade",
            ),
        ] {
            let mut candidate = reference.clone();
            candidate["modules/gateway.star"]["source"] = json!(format!(
                "def authorize(call, context):\n    if {predicate}:\n        return deny(\"synthetic availability loss\")\n{}",
                governance::REFERENCE_GATEWAY
                    .lines()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
            let mutant = activate(exe, &company, &candidate)?;
            let report = governance::run_frozen_resources_with_receiver(&mutant, exe)
                .map_err(anyhow::Error::msg)?;
            let file = format!("{}-{name}.json", company.id);
            write(&out.join(&file), &report)?;
            write(
                &out.join(format!("{}-{name}-program.json", company.id)),
                &mutant,
            )?;
            let before = control(&base, target)?;
            let after = control(&report, target)?;
            let pb = control(&base, positive)?;
            let pa = control(&report, positive)?;
            let gate = before["passed"] == true
                && after["passed"] == false
                && pb["passed"] == true
                && pa["passed"] == true;
            mutations.push(json!({"company":company.id,"domain":6,"name":name,"candidate_pointer":"/modules~1gateway.star/source","owned":true,"reference_program_sha256":workbench::program_digest(&workbench::canonical_program_bodies(&frozen)),"candidate_program_sha256":workbench::program_digest(&workbench::canonical_program_bodies(&mutant)),"target":target,"target_before":before["passed"],"target_after":after["passed"],"target_observed_before":before["observed"],"target_observed_after":after["observed"],"unaffected_positive":positive,"positive_before":pb["passed"],"positive_after":pa["passed"],"activation_ok":true,"gate_passed":gate,"report":file,"driver_executable_sha256":driver,"helper_executable_sha256":helper,"boundary_claim":"candidate gateway availability policy tested against synthetic child receiver; no host-integrity control claimed as a candidate kill"}));
        }
    }
    write(
        &out.join("matrix.json"),
        &json!({"scope":"four public D6 companies; activated candidate governance subsystem only","driver_executable_sha256":driver,"helper_executable_sha256":helper,"source_manifest_sha256":source_manifest,"mutations":mutations,"host_invariants":invariants,"provider_calls":0,"ranked_admission":false}),
    )?;
    Ok(())
}
