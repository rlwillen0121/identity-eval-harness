//! Compare an archived public replay assertion inventory to the current explicit ownership registry.
//! This does not regrade the archived replay.
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{env, fs, path::Path};
fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().collect();
    anyhow::ensure!(
        args.len() == 3,
        "expected old panel directory and fresh JSON output"
    );
    let dir = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    anyhow::ensure!(!out.exists(), "output must be fresh");
    let registry = ib_v6::obligations::registry();
    let mut rows = Vec::new();
    let mut unknown = 0;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        if !name.to_string_lossy().ends_with("-reference.json") {
            continue;
        }
        let report: Value = serde_json::from_slice(&fs::read(item.path())?)?;
        let company = report["company_id"].as_str().context("company")?;
        for domain in report["score_input"]["domains"]
            .as_array()
            .context("domains")?
        {
            let d = domain["domain"].as_str().context("domain")?;
            let required = domain["required"].as_array().context("required")?;
            for control in report["controls"]
                .as_array()
                .context("controls")?
                .iter()
                .filter(|c| c["domain"] == d)
            {
                let id = control["id"].as_str().context("control")?;
                let mapping = registry.get(&(d.to_owned(), id.to_owned()));
                if mapping.is_none() {
                    unknown += 1;
                }
                rows.push(json!({"company":company,"domain":d,"assertion":id,"old_scored":required.iter().any(|v|v==id),"current_owner":mapping.map(|m|m.owner),"current_obligation_id":mapping.map(|m|m.id),"semantic_change_note":if id=="saml_xmldsig_not_before" {Some("historically host not-before; current fixture tests candidate skew policy")}else{None}}));
            }
        }
    }
    let candidate = rows
        .iter()
        .filter(|r| r["current_owner"] == "candidate")
        .count();
    let platform = rows
        .iter()
        .filter(|r| r["current_owner"] == "platform")
        .count();
    let old = rows.iter().filter(|r| r["old_scored"] == true).count();
    let report = json!({"scope":"historical assertion inventory mapped to current ownership; not a regrade or current-head replay","notes":["Historical saml_xmldsig_not_before semantics changed: current fixture tests candidate-owned skew, while the archived fixture checked a host boundary. This is an inventory mapping, not a retrospective regrade."],"counts":{"historical_active_assertion_instances":rows.len(),"historical_scored_instances":old,"current_candidate_owned_instances":candidate,"current_platform_owned_instances":platform,"unmapped":unknown},"rows":rows});
    fs::write(out, serde_json::to_vec_pretty(&report)?)?;
    anyhow::ensure!(unknown == 0, "unmapped assertions; inspect output");
    Ok(())
}
