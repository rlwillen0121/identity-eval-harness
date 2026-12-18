use super::*;

/// The calibration CLI consumes committed native run directories, never a free-text
/// assertion that a cheap diagnostic used a vendor maximum.
pub(in crate::v6) fn verify_calibration_receipts(
    root: &Path,
    input: &ib_v6::calibration::CalibrationInput,
) -> Result<()> {
    let mut panel = None;
    let mut provider = None;
    let mut verify = |receipt: &str, company: &str, fingerprint: &str| -> Result<Value> {
        let path = resolve(root, Path::new(receipt));
        ensure!(
            path.is_dir(),
            "calibration receipt must name a committed native run directory"
        );
        let metadata = json_file(&path.join("run.json"))?;
        let adapter = &metadata["adapter"];
        // One panel, one transport: CPA and process-boundary receipts never pool.
        let transport = adapter["provider"].as_str().unwrap_or_default().to_owned();
        if let Some(ref first) = provider {
            ensure!(
                *first == transport,
                "calibration cannot pool CPA and process-boundary receipts"
            );
        } else {
            provider = Some(transport);
        }
        // Verified once per process: re-deriving a process-boundary input reads the same report.
        let verified = crate::v6::calibration_panel::verified_report(&path)?;
        ensure!(
            metadata["company"] == company && adapter["run_admission"]["mode"] == "calibrated_dev",
            "diagnostic/scripted or mismatched run cannot enter calibration"
        );
        let documented = if adapter["transport_class"] == "process_boundary" {
            ensure!(
                adapter["provider"] == "native_cli"
                    && adapter["run_admission"]["transport"] == "process_boundary"
                    && adapter["vendor_maximum_verified"] == false
                    && verified["process_receipts_verified"]
                        .as_u64()
                        .is_some_and(|n| n > 0),
                "process-boundary calibration run lacks its verified process receipts"
            );
            let capability: ib_v6::capabilities::NativeCliCapability =
                serde_json::from_value(adapter["run_admission"]["vendor_capability"].clone())?;
            ensure!(
                capability.cli == adapter["cli"].as_str().unwrap_or_default()
                    && capability.model == adapter["model"].as_str().unwrap_or_default()
                    && capability.effort == adapter["effort"].as_str().unwrap_or_default(),
                "capability row documents another configuration"
            );
            ib_v6::capabilities::admit_native_cli_capability(
                &capability,
                adapter["cli_version"]
                    .as_str()
                    .context("missing CLI version")?,
            )?;
            super::registration::check_setup(
                &capability,
                Some(&std::collections::BTreeMap::new()),
            )?;
            true
        } else {
            ensure!(
                adapter["provider"] == "global_cpa"
                    && adapter["output_parameter"] == "max_output_tokens",
                "diagnostic/scripted or mismatched run cannot enter calibration"
            );
            let trusted = super::super::probe::calibrated_capability(
                adapter["model"].as_str().context("missing model")?,
                adapter["effort"].as_str().context("missing effort")?,
                adapter["requested_output_tokens"]
                    .as_u64()
                    .context("missing allowance")?,
            )?;
            ensure!(
                adapter["run_admission"]["vendor_capability"] == trusted,
                "calibration capability pin differs from source-reviewed evidence"
            );
            false
        };
        ensure!(
            metadata["registration"].is_object(),
            "calibration run lacks predispatch panel registration"
        );
        super::registration::check_unchanged(&metadata["registration"])?;
        let identity =
            super::registration::verify_input_binding(root, input, &metadata["registration"])?;
        if let Some(ref expected) = panel {
            ensure!(
                *expected == identity,
                "calibration cannot pool different versions, panels, or measurement registrations"
            );
        } else {
            panel = Some(identity);
        }
        let base = &metadata["base_adapter"];
        ensure!(
            base.is_object(),
            "calibration run lacks committed base adapter"
        );
        let base_digest = protocol::digest(serde_json::to_vec(base)?);
        let mut expected = base.clone();
        if documented {
            expected["native_allowance_documented"] = json!(true);
        } else {
            expected["vendor_maximum_verified"] = json!(true);
        }
        expected["run_admission"] = adapter["run_admission"].clone();
        ensure!(
            expected == *adapter,
            "calibration adapter differs from registered base configuration"
        );
        ensure!(
            base_digest == fingerprint && metadata["registration"]["adapter_sha256"] == base_digest,
            "calibration fingerprint differs from committed adapter"
        );
        Ok(metadata)
    };
    for slot in &input.slots {
        let metadata = verify(&slot.receipt, &slot.company, &slot.fingerprint)?;
        ensure!(
            metadata["control"].is_null() && metadata["binary_sha256"] == slot.candidate_digest,
            "calibration slot candidate/control mismatch"
        );
    }
    for control in &input.controls {
        let metadata = verify(&control.receipt, &control.company, &control.fingerprint)?;
        ensure!(
            metadata["control"] == serde_json::to_value(control.restriction)?,
            "calibration restricted control mismatch"
        );
    }
    Ok(())
}
