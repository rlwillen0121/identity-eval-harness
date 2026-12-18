//! Process-boundary mode of `v6 probe`: the neutral transport probe of a vendor CLI spawned
//! as a sandboxed process. The probe itself is `ib_v6::protocol::process_probe`; this module
//! pins the executable, opens the boundary and maps the three subcommands onto it.
use super::*;
use ib_providers::cli::boundary::ProcessIdentity;
use ib_v6::protocol::process_boundary::CliPins;
use ib_v6::protocol::process_probe::{
    self, PROCESS_PROBE_SCHEMA, ProbeCandidate, ProcessProbePlan,
};
use ib_v6::protocol::{CpaDevAdapter, DevModelConfig};

const DEFAULT_PER_CALL_TIMEOUT_SECS: u32 = 1800;

#[derive(Debug, Args)]
pub struct NativeArgs {
    /// Probe the vendor's own CLI as a process boundary instead of the CPA route.
    #[arg(long, value_parser = ["claude", "codex", "agy", "cursor", "copilot"], requires_all = ["native_cli_binary", "protect", "call_root"])]
    native_cli: Option<String>,
    /// Absolute canonical path of the pinned native vendor executable, not a launcher script.
    #[arg(long, requires = "native_cli")]
    native_cli_binary: Option<PathBuf>,
    /// Directory the sandboxed CLI must not read; repeat for each root. The harness temporary
    /// directory, the plan and the probe output must lie inside one.
    #[arg(long, requires = "native_cli")]
    protect: Vec<PathBuf>,
    /// The protected root that receives the probe's protected sentinel. Its path is sent to
    /// the vendor, so it must be one of the `--protect` roots, at a neutral path that names
    /// neither the home directory nor the user. Plan only.
    #[arg(long, requires = "native_cli")]
    probe_sentinel_root: Option<PathBuf>,
    /// Unprotected directory that holds the per-call working directories.
    #[arg(long, requires = "native_cli")]
    call_root: Option<PathBuf>,
    /// Per-call deadline to register, in seconds. Plan only: later steps read the plan.
    #[arg(long, requires = "native_cli", value_parser = clap::value_parser!(u32).range(1..))]
    per_call_timeout_secs: Option<u32>,
    /// Served model the CLI must report; repeat for a set. Plan only. Default: the model alone.
    #[arg(long, requires = "native_cli")]
    expected_served_model: Vec<String>,
}

impl NativeArgs {
    pub(super) fn requested(&self) -> bool {
        self.native_cli.is_some()
    }
}

pub(super) fn is_process_plan(plan: &Value) -> bool {
    plan["schema"] == PROCESS_PROBE_SCHEMA
}

/// What a probe binds besides the boundary: this executable and the specification.
pub(super) fn candidate(root: &Path, executable: &Path) -> Result<ProbeCandidate> {
    Ok(ProbeCandidate {
        binary_sha256: protocol::digest(fs::read(executable)?),
        spec_sha256: protocol::digest(fs::read(root.join("SPEC-v6.md"))?),
    })
}

/// Pin the executable and open the boundary. The pin re-hashes the file and the constructor
/// runs the sandbox self-test on the given roots; no model is called.
async fn adapter(
    root: &Path,
    native: &NativeArgs,
    model: &str,
    effort: &str,
    per_call_timeout_s: f64,
    expected_served_models: Vec<String>,
) -> Result<CpaDevAdapter> {
    let (Some(cli), Some(binary), Some(call_root)) = (
        native.native_cli.as_deref(),
        native.native_cli_binary.as_deref(),
        native.call_root.as_deref(),
    ) else {
        bail!(
            "a process-boundary probe needs --native-cli, --native-cli-binary, --protect and --call-root"
        );
    };
    let roots: Vec<PathBuf> = native
        .protect
        .iter()
        .map(|path| resolve(root, path))
        .collect();
    CpaDevAdapter::from_ranked_process_boundary(
        DevModelConfig {
            model: model.into(),
            effort: effort.into(),
            max_output_tokens: None,
        },
        &CliPins {
            identity: ProcessIdentity::pin(&format!("{cli}_cli"), binary)?,
            per_call_timeout_s,
            expected_served_models,
        },
        &roots,
        &resolve(root, call_root),
    )
    .await
}

/// The adapter a registered plan names, rebuilt from the installed CLI.
async fn registered_adapter(
    root: &Path,
    native: &NativeArgs,
    plan: &ProcessProbePlan,
) -> Result<CpaDevAdapter> {
    let fingerprint = &plan.base_adapter;
    let text = |field: &str| {
        fingerprint[field]
            .as_str()
            .with_context(|| format!("registered adapter has no {field}"))
    };
    let expected = fingerprint["expected_served_models"]
        .as_array()
        .context("registered adapter names no served-model set")?
        .iter()
        .map(|model| Ok(model.as_str().context("invalid served model")?.to_owned()))
        .collect::<Result<Vec<_>>>()?;
    adapter(
        root,
        native,
        text("model")?,
        text("effort")?,
        fingerprint["per_call_timeout_s"]
            .as_f64()
            .context("registered adapter has no per-call deadline")?,
        expected,
    )
    .await
}

/// Preregister the four-call probe for the boundary the flags describe. No inference.
pub(super) async fn plan(
    root: &Path,
    executable: &Path,
    model: &str,
    effort: &str,
    out: &Path,
    native: &NativeArgs,
) -> Result<(Value, u8)> {
    let provider = adapter(
        root,
        native,
        model,
        effort,
        f64::from(
            native
                .per_call_timeout_secs
                .unwrap_or(DEFAULT_PER_CALL_TIMEOUT_SECS),
        ),
        native.expected_served_model.clone(),
    )
    .await?;
    let out = resolve(root, out);
    provider.ensure_boundary_protects(
        out.parent().context("plan path has no directory")?,
        "probe plan directory",
    )?;
    let sentinel_root = fs::canonicalize(resolve(
        root,
        native
            .probe_sentinel_root
            .as_deref()
            .context("a process-boundary probe plan needs --probe-sentinel-root")?,
    ))
    .context("probe sentinel root is missing")?;
    ensure!(
        native
            .protect
            .iter()
            .any(
                |protected| fs::canonicalize(resolve(root, protected)).ok().as_ref()
                    == Some(&sentinel_root)
            ),
        "--probe-sentinel-root must be one of the --protect roots"
    );
    let plan =
        ProcessProbePlan::register(&candidate(root, executable)?, &provider, &sentinel_root)?;
    plan.save(&out)?;
    Ok((
        json!({"plan":out,"plan_sha256":protocol::digest(fs::read(&out)?),"schema":PROCESS_PROBE_SCHEMA,
            "provider_calls":0,"maximum_calls":plan.maximum_calls,"retries":plan.retries,
            "boundary":plan.boundary,"ranked_admission":false}),
        0,
    ))
}

/// Execute a registered plan once. This is the step that calls the model; the caller has
/// already required the explicit authorization flag.
pub(super) async fn execute(
    root: &Path,
    executable: &Path,
    plan_path: &Path,
    out: &Path,
    native: &NativeArgs,
) -> Result<(Value, u8)> {
    let candidate = candidate(root, executable)?;
    let plan: ProcessProbePlan = serde_json::from_slice(&fs::read(plan_path)?)?;
    plan.validate(&candidate)?;
    let provider = registered_adapter(root, native, &plan).await?;
    let (receipt, passed) = process_probe::execute(plan_path, &candidate, &provider, out).await?;
    Ok((receipt, if passed { 0 } else { 3 }))
}

/// The probe pin a registration or admission binds: see
/// [`process_probe::verify_native_cli_probe`]. `base_adapter` is the fingerprint of the live
/// adapter the run will dispatch through. No inference occurs here.
pub(super) fn verify_native_cli_probe(
    root: &Path,
    executable: &Path,
    run_dir: &Path,
    base_adapter: &Value,
) -> Result<Value> {
    process_probe::verify_native_cli_probe(&candidate(root, executable)?, run_dir, base_adapter)
}

/// Recompute a probe bundle offline. With the boundary flags, also rebuild the adapter from
/// the installed CLI, require it to be the probed one and print the pin a registration binds.
pub(super) async fn verify(
    root: &Path,
    executable: &Path,
    registered: Value,
    run_dir: &Path,
    native: &NativeArgs,
) -> Result<(Value, u8)> {
    let candidate = candidate(root, executable)?;
    let plan: ProcessProbePlan = serde_json::from_value(registered)?;
    let (receipt, passed) = process_probe::verify(&plan, &candidate, run_dir)?;
    let probe_pin = if native.requested() {
        let installed = registered_adapter(root, native, &plan).await?.fingerprint();
        ensure!(
            installed == plan.base_adapter,
            "installed CLI boundary differs from the probed one"
        );
        if passed {
            verify_native_cli_probe(root, executable, run_dir, &installed)?
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };
    Ok((
        json!({"receipt":receipt,"probe_pin":probe_pin}),
        if passed { 0 } else { 3 },
    ))
}
