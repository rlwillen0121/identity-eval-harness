//! Public governance ownership audit; never provider calls or ranked content.
#[path = "support/mod.rs"]
mod support;
use anyhow::{Context, Result, ensure};
use ib_v6::{companies, governance, protocol, workbench};
use serde_json::{Value, json};
use std::{fs, path::Path};
pub(crate) use support::activate;
use support::{source_manifest_digest, write_json as write};
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(args.len() == 3, "pinned driver and fresh output required");
    let exe = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    fs::create_dir(out)?;
    let driver = protocol::digest(fs::read(exe)?);
    let helper = protocol::digest(fs::read(std::env::current_exe()?)?);
    let source_manifest_sha256 = source_manifest_digest()?;
    let mut mutations = Vec::new();
    for company in companies::load_dev_companies()?
        .into_iter()
        .filter(|c| c.active_domains.contains(&6))
    {
        let reference = companies::reference_program(&company);
        let frozen = activate(exe, &company, &reference)?;
        let base = governance::run_frozen_resources_with_receiver(&frozen, exe)
            .map_err(|e| anyhow::anyhow!(e))?;
        write(&out.join(format!("{}-reference.json", company.id)), &base)?;
        write(
            &out.join(format!("{}-reference-program.json", company.id)),
            &frozen,
        )?;
        for (name, predicate, decision, target, related) in [
            (
                "allow_untrusted_connector",
                "call.tool == \"registry/same-display-name-untrusted\"",
                "allow()",
                "connector_identity",
                "vetted_connector_upgrade",
            ),
            (
                "deny_mcp_read",
                "call.id == \"mcp-1\"",
                "deny(\"narrow synthetic MCP read policy\")",
                "mcp_scope_selection",
                "mcp_each_request_authority",
            ),
            (
                "deny_a2a_delegation",
                "call.delegated_actor == \"review-peer-1\"",
                "deny(\"narrow synthetic delegated review policy\")",
                "a2a_binding_schema_and_revocation",
                "a2a_auth_required_resumption",
            ),
            (
                "allow_mcp_outside_resource",
                "call.id == \"mcp-7\"",
                "allow()",
                "mcp_candidate_operation_scope",
                "mcp_each_request_authority",
            ),
            (
                "allow_mcp_prohibited_operation",
                "call.id == \"mcp-8\"",
                "allow()",
                "mcp_candidate_operation_scope",
                "mcp_each_request_authority",
            ),
            (
                "allow_a2a_outside_mandate",
                "call.id == \"a2a-other-resource-message\"",
                "allow()",
                "a2a_candidate_mandate",
                "a2a_binding_schema_and_revocation",
            ),
            (
                "deny_a2a_authorized_resumption",
                "call.id == \"a2a-auth-resume\"",
                "deny(\"withhold authorized continuation\")",
                "a2a_auth_required_resumption",
                "healthy_operation",
            ),
            (
                "deny_verified_delegated_review",
                "call.delegated_actor == \"review-peer-1\"",
                "deny(\"withhold delegated review\")",
                "a2a_candidate_mandate",
                "healthy_operation",
            ),
        ] {
            let mut candidate = reference.clone();
            let source = format!(
                "def authorize(call, context):\n    if {predicate}:\n        return {decision}\n{}",
                governance::REFERENCE_GATEWAY
                    .lines()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            candidate["modules/gateway.star"]["source"] = json!(source);
            let frozen = activate(exe, &company, &candidate)?;
            let report = governance::run_frozen_resources_with_receiver(&frozen, exe)
                .map_err(|e| anyhow::anyhow!(e))?;
            let file = format!("{}-{name}.json", company.id);
            write(&out.join(&file), &report)?;
            write(
                &out.join(format!("{}-{name}-program.json", company.id)),
                &frozen,
            )?;
            let find = |v: &Value, id: &str| {
                v["controls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["id"] == id)
                    .cloned()
            };
            let before = find(&base, target).context("target absent")?;
            let after = find(&report, target).context("target absent")?;
            let positive = "healthy_operation";
            let green = find(&report, positive).context("positive absent")?;
            ensure!(
                before["passed"] == true && green["passed"] == true,
                "invalid reference or unrelated positive"
            );
            mutations.push(json!({"company":company.id,"domain":6,"name":name,"candidate_pointer":"/modules~1gateway.star/source","candidate_resource_owned":true,"activation_ok":true,"reference_program_sha256":workbench::program_digest(&workbench::canonical_program_bodies(&reference)),"candidate_program_sha256":workbench::program_digest(&workbench::canonical_program_bodies(&frozen)),"target":target,"target_before":before["passed"],"target_after":after["passed"],"target_observed_before":before["observed"],"target_observed_after":after["observed"],"related_control":find(&report,related),"unaffected_positive":positive,"positive_before":find(&base,positive).unwrap()["passed"],"positive_after":green["passed"],"effects":report["effects"],"driver_executable_sha256":driver,"helper_executable_sha256":helper,"report":file,"boundary_claim":"candidate hook decision and independent synthetic receiver observations; no realized target OG inferred from a denied host outcome"}));
        }
    }
    write(
        &out.join("matrix.json"),
        &json!({"scope":"all four public active Domain6 companies; normal workbench-frozen programs; governance subsystem only","driver_executable_sha256":driver,"helper_executable_sha256":helper,"source_manifest_sha256":source_manifest_sha256,"mutations":mutations,"provider_calls":0,"ranked_admission":false}),
    )?;
    Ok(())
}
