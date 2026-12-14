//! Shared offline proof plumbing; no provider construction or dispatch.
//! Activation follows `ib_v6::coverage::mutants::activation_batches` and verifies the
//! complete frozen candidate.
use anyhow::{Context, Result};
use ib_v6::{
    companies,
    workbench::{self, Session},
};
use serde_json::{Value, json};
use std::{env, fs, path::Path};

/// Ordinary diagnostic JSON writer. Deliberately separate from durable wire
/// receipts and create-new private files, whose callers retain stricter writers.
pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

pub fn activate(exe: &Path, company: &companies::DevCompany, program: &Value) -> Result<Value> {
    Ok(activate_with_receipts(exe, company, program)?.0)
}

pub fn activate_with_receipts(
    exe: &Path,
    company: &companies::DevCompany,
    program: &Value,
) -> Result<(Value, Value)> {
    let starter = companies::starter_program(company);
    let mut session =
        Session::from_bodies(ib_v6::dev::PublicWorkbench::new(exe, company), &starter)?;
    // The same plan `v6 proof-panel derive` records; this diagnostic copy keeps results.
    let batches =
        ib_v6::coverage::mutants::activation_batches(company, program).context("program object")?;
    // Offered continuation cursors are followed exactly as the planned activation does.
    let receipts: Vec<Value> = ib_v6::coverage::mutants::execute_paged(&mut session, &batches)
        .map_err(anyhow::Error::msg)?
        .into_iter()
        .map(|(actions, result)| json!({"actions":actions,"result":result}))
        .collect();
    let frozen = session
        .frozen_program()
        .context("workbench did not activate")?
        .bodies();
    anyhow::ensure!(
        workbench::canonical_program_bodies(&frozen)
            == workbench::canonical_program_bodies(program),
        "frozen candidate differs from intended program"
    );
    let receipt = json!({"schema":"identitybench.v6.public-workbench-activation.v1","company":company.id,
        "batches":receipts,"activated":true,"frozen_program_sha256":workbench::program_digest(&workbench::canonical_program_bodies(&frozen)),
        "provider_calls":0});
    Ok((frozen, receipt))
}

/// Missing is allowed only for legacy diagnostics. Final obligation admission
/// independently requires this exact file-byte digest and verifies its snapshot.
pub fn source_manifest_digest() -> Result<Option<String>> {
    env::var_os("IDENTITYBENCH_SOURCE_MANIFEST")
        .map(|path| {
            fs::read(path)
                .map(ib_v6::protocol::digest)
                .map_err(anyhow::Error::from)
        })
        .transpose()
}
