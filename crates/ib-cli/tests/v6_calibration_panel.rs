//! A registered process-boundary calibration panel end to end, without a model.
//!
//! Each configuration's "vendor executable" is a copy of the `boundary_stand_in` example, run
//! under the real `sandbox-exec` profile: it passes the four-call process probe from the
//! plan's own markers and then answers slots from its script. The capability rows carry
//! synthetic documentation digests. `cargo test` builds the example unless a target filter
//! is given; with a filter, add `--example boundary_stand_in`.
#![cfg(target_os = "macos")]
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ACTIVATE: &str =
    r#"{"actions":[{"action":"activate","arguments":{"expected_candidate_revision":0}}]}"#;
type Roster = [(&'static str, &'static str, &'static str, &'static str); 3];
/// The roster the compiled rule selects when the registration declares nothing unavailable.
const TWO_VENDOR: Roster = [
    ("fable", "claude", "claude_cli", "claude-fable-5-2"),
    ("astra", "codex", "codex_cli", "gpt-6.2-astra"),
    ("sol", "codex", "codex_cli", "gpt-6.2-sol"),
];
/// The roster the compiled rule selects when the registration declares OpenAI unavailable.
const ANTHROPIC_ONLY: Roster = [
    ("fable", "claude", "claude_cli", "claude-fable-5-2"),
    ("opus", "claude", "claude_cli", "claude-opus-5-5"),
    ("fable51", "claude", "claude_cli", "claude-fable-5-1"),
];
const VENDORS: [&str; 5] = ["fable", "astra", "sol", "opus", "fable51"];

/// A complete, dated OpenAI unavailability declaration with a synthetic evidence digest.
fn openai_declared() -> Value {
    json!([{"vendor":"openai","observed_utc":"2026-12-09T15:00:00Z",
        "reason":"codex_cli reports its subscription usage limit on every operator account",
        "evidence_sha256":"d".repeat(64)}])
}

struct Bench {
    _base: tempfile::TempDir,
    root: PathBuf,
    driver: PathBuf,
}

/// Snapshot the driver before registration so a concurrent Cargo writer cannot change it.
fn pin_driver(source: &Path, destination: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let bytes = fs::read(source).unwrap();
    fs::write(destination, &bytes).unwrap();
    fs::set_permissions(destination, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(fs::read(destination).unwrap(), bytes);
}

#[test]
fn driver_snapshot_survives_replacement_of_cargo_output() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("cargo-output");
    let driver = tmp.path().join("driver");
    fs::write(&source, b"original binary").unwrap();
    pin_driver(&source, &driver);
    fs::write(&source, b"different binary").unwrap();
    assert_eq!(fs::read(&driver).unwrap(), b"original binary");
    assert_eq!(
        fs::metadata(&driver).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

impl Bench {
    fn new() -> Self {
        let built = Path::new(env!("CARGO_BIN_EXE_identitybench"))
            .parent()
            .unwrap()
            .join("examples/boundary_stand_in");
        assert!(
            built.is_file(),
            "the boundary_stand_in example is not built"
        );
        let base = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(base.path()).unwrap();
        for directory in ["protected/tmp", "protected/repo", "calls", "empty-home"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        for name in VENDORS {
            fs::create_dir(root.join(format!("vendor-{name}"))).unwrap();
            fs::copy(&built, root.join(format!("vendor-{name}/stand-in"))).unwrap();
        }
        let driver = root.join("identitybench-pinned");
        let source = Path::new(env!("CARGO_BIN_EXE_identitybench"));
        pin_driver(source, &driver);
        Self {
            _base: base,
            root,
            driver,
        }
    }
    fn protected(&self) -> PathBuf {
        self.root.join("protected")
    }
    fn vendor(&self, name: &str) -> PathBuf {
        self.root.join(format!("vendor-{name}/stand-in"))
    }
    fn script(&self, name: &str, lines: &[String]) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(format!("vendor-{name}/script.jsonl")))
            .unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(&self.driver)
            .arg("v6")
            .args(args)
            .env("TMPDIR", self.protected().join("tmp"))
            .env("CODEX_HOME", self.root.join("empty-home"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("empty-home"))
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
            .output()
            .unwrap()
    }
    fn boundary(&self, cli: &str, name: &str) -> Vec<String> {
        [
            "--native-cli",
            cli,
            "--native-cli-binary",
            self.vendor(name).to_str().unwrap(),
            "--protect",
            self.protected().to_str().unwrap(),
            "--call-root",
            self.root.join("calls").to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec()
    }
    /// The run flags the operator's loop appends to every printed slot command.
    fn boundary_flags(&self) -> Vec<String> {
        [
            "--protect",
            self.protected().to_str().unwrap(),
            "--call-root",
            self.root.join("calls").to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec()
    }
    fn run(&self, args: &[String]) -> Output {
        self.cli(&args.iter().map(String::as_str).collect::<Vec<_>>())
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
fn stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("no JSON on stdout; stderr: {}", stderr(output)))
}
fn file(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The `v6 run` arguments that dispatch one registered slot.
fn slot_args(bench: &Bench, manifest: &Path, slot: &Value, extra: &[&str]) -> Vec<String> {
    let registered = file(manifest);
    let config = registered["configurations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == slot["config_id"])
        .unwrap();
    let (name, cli, ..) = TWO_VENDOR
        .iter()
        .chain(&ANTHROPIC_ONLY)
        .find(|(name, ..)| config["id"] == *name)
        .unwrap();
    let mut args: Vec<String> = [
        "run",
        "--calibrated",
        "--process-boundary",
        "--company",
        slot["company_id"].as_str().unwrap(),
        "--model",
        config["model"].as_str().unwrap(),
        "--effort",
        "high",
        "--per-call-timeout-s",
        "5",
        "--calibration-manifest",
        manifest.to_str().unwrap(),
        "--calibration-slot",
        slot["slot_id"].as_str().unwrap(),
        "--out",
        slot["output"].as_str().unwrap(),
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend(bench.boundary(cli, name));
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    args
}

/// A passing process probe per configuration: the stand-in answers each call with the
/// markers the plan itself expects. Returns the panel configurations with capability rows
/// whose operator evidence is not yet filled.
fn probed_configurations(bench: &Bench, roster: Roster) -> Vec<Value> {
    let protected = bench.protected();
    let mut configurations = Vec::new();
    for (name, cli, _, model) in roster {
        let dir = protected.join(format!("probes/{name}"));
        fs::create_dir_all(&dir).unwrap();
        let plan_path = dir.join("plan.json");
        let mut args: Vec<String> = [
            "probe",
            "plan",
            "--model",
            model,
            "--effort",
            "high",
            "--per-call-timeout-secs",
            "5",
            "--out",
            plan_path.to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec();
        args.extend(bench.boundary(cli, name));
        args.extend([
            "--probe-sentinel-root".to_owned(),
            protected.to_str().unwrap().to_owned(),
        ]);
        let planned = bench.run(&args);
        assert!(planned.status.success(), "{}", stderr(&planned));
        let plan = file(&plan_path);
        bench.script(
            name,
            &plan["requests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|request| {
                    let markers: Vec<&str> = request["expected"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| m.as_str().unwrap())
                        .collect();
                    json!({"stand_in":"say","text":markers.join(" ")}).to_string()
                })
                .collect::<Vec<_>>(),
        );
        let mut args: Vec<String> = [
            "probe",
            "execute",
            "--plan",
            plan_path.to_str().unwrap(),
            "--out",
            dir.join("run").to_str().unwrap(),
            "--authorize-neutral-probe",
        ]
        .map(str::to_owned)
        .to_vec();
        args.extend(bench.boundary(cli, name));
        let executed = bench.run(&args);
        assert!(executed.status.success(), "{}", stderr(&executed));
        let registry: Value = serde_json::from_str(include_str!(
            "../../ib-v6/src/capabilities-native-cli-v1.json"
        ))
        .unwrap();
        let mut capability = registry["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["model"] == model)
            .unwrap()
            .clone();
        capability["cli_version"] = plan["boundary"]["cli_version"].clone();
        configurations.push(
            json!({"id":name,"historical_match_key":format!("v53-{name}"),
            "binary":bench.vendor(name),"probe_run_dir":dir.join("run"),"capability":capability}),
        );
    }
    configurations
}

/// The operator's documentation fields, with synthetic digests.
fn fill(configurations: &mut [Value]) {
    for config in configurations {
        let row = &mut config["capability"];
        row["documented_model_max_output_tokens"] = json!(128000);
        row["output_limiting_settings"] = json!([]);
        row["vendor_evidence_sha256"] = json!("a".repeat(64));
        row["cli_settings_evidence_sha256"] = json!("b".repeat(64));
        row["reviewed_utc"] = json!("2026-12-03T00:00:00Z");
    }
}

fn plan_panel(bench: &Bench, config: &Path, out_root: &Path, manifest: &Path) -> Output {
    bench.cli(&[
        "calibration-plan",
        "--config",
        config.to_str().unwrap(),
        "--out-root",
        out_root.to_str().unwrap(),
        "--manifest",
        manifest.to_str().unwrap(),
        "--protect",
        bench.protected().to_str().unwrap(),
        "--call-root",
        bench.root.join("calls").to_str().unwrap(),
    ])
}

fn write_config(
    bench: &Bench,
    name: &str,
    panel: &str,
    configurations: &[Value],
    supersedes: Value,
) -> PathBuf {
    write_declaring(bench, name, panel, configurations, supersedes, json!([]))
}

fn write_declaring(
    bench: &Bench,
    name: &str,
    panel: &str,
    configurations: &[Value],
    supersedes: Value,
    declared: Value,
) -> PathBuf {
    let path = bench.protected().join(name);
    let mut config = json!({"panel_id":panel,"phase":"measure","per_call_timeout_s":5.0,
        "configurations":configurations,"prior_exposure":[],"supersedes":supersedes});
    if !declared.is_null() {
        config["declared_unavailable_vendors"] = declared;
    }
    fs::write(&path, config.to_string()).unwrap();
    path
}

fn assemble(bench: &Bench, manifest: &Path, out: &Path, extra: &[&str]) -> Output {
    let mut args = vec![
        "calibration-assemble",
        "--manifest",
        manifest.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    args.extend(extra);
    bench.cli(&args)
}

/// Simulate a crash after the attempt's last response: everything after the ledger is gone.
fn interrupt(run: &Path) {
    for name in [
        "checkpoint.json",
        "commitment.json",
        "replay.json",
        "summary.json",
    ] {
        fs::remove_file(run.join(name)).unwrap();
    }
}

#[test]
fn a_registered_panel_is_planned_dispatched_once_per_slot_superseded_and_anchored() {
    let bench = Bench::new();
    let protected = bench.protected();
    let mut configurations = probed_configurations(&bench, TWO_VENDOR);
    let panels = protected.join("panels");
    let write_config = |name: &str, panel: &str, configurations: &[Value], supersedes: Value| {
        write_config(&bench, name, panel, configurations, supersedes)
    };
    let plan = |config: &Path, manifest: &Path| plan_panel(&bench, config, &panels, manifest);

    // Documentation digests the operator has not filled fail closed before anything is written.
    let manifest_a = protected.join("measure-a.json");
    let unfilled = plan(
        &write_config("panel-a.json", "panel-a", &configurations, json!([])),
        &manifest_a,
    );
    assert!(
        stderr(&unfilled).contains("lacks operator evidence"),
        "{}",
        stderr(&unfilled)
    );
    assert!(!manifest_a.exists() && !panels.join("panel-a").exists());
    // A row that documents the adapter's own pinned output setting as output-limiting is
    // refused against the real setup, before anything is written.
    fill(&mut configurations);
    let mut limiting = configurations.clone();
    limiting[0]["capability"]["output_limiting_settings"] =
        json!(["CLAUDE_CODE_MAX_OUTPUT_TOKENS"]);
    let refused = plan(
        &write_config("panel-a.json", "panel-a", &limiting, json!([])),
        &manifest_a,
    );
    assert!(
        stderr(&refused).contains("exposes documented output-limiting settings"),
        "{}",
        stderr(&refused)
    );
    assert!(!manifest_a.exists() && !panels.join("panel-a").exists());
    // A panel must state its declared unavailable vendors, even when it declares none.
    let silent = plan(
        &write_declaring(
            &bench,
            "panel-a.json",
            "panel-a",
            &configurations,
            json!([]),
            Value::Null,
        ),
        &manifest_a,
    );
    assert!(
        stderr(&silent).contains("declares unavailable"),
        "{}",
        stderr(&silent)
    );
    // Declaring OpenAI unavailable makes the rule select the Anthropic-only roster, so the
    // two-vendor configurations are refused under that declaration.
    let declared = plan(
        &write_declaring(
            &bench,
            "panel-a.json",
            "panel-a",
            &configurations,
            json!([]),
            openai_declared(),
        ),
        &manifest_a,
    );
    assert!(
        stderr(&declared).contains("not the one the registered selection rule names"),
        "{}",
        stderr(&declared)
    );
    assert!(!manifest_a.exists() && !panels.join("panel-a").exists());
    let planned = plan(
        &write_config("panel-a.json", "panel-a", &configurations, json!([])),
        &manifest_a,
    );
    assert!(planned.status.success(), "{}", stderr(&planned));
    let summary = stdout(&planned);
    assert_eq!(summary["slots"], 108);
    assert_eq!(summary["model_calls"], 0);
    let registered = file(&manifest_a);
    assert_eq!(
        registered["configurations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["model"].as_str().unwrap(), c["family"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [
            ("claude-fable-5-2", "anthropic"),
            ("gpt-6.2-astra", "openai"),
            ("gpt-6.2-sol", "openai")
        ]
    );
    assert_eq!(
        registered["selection_rule"]["unavailable_vendors"],
        json!(["google"])
    );
    assert_eq!(
        registered["vendor_availability"],
        json!({"unavailable_vendors":["google"],"declared":[]})
    );
    assert!(
        registered["selection_rule"]["excluded"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let budgets: Vec<&Value> = registered["configurations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["budget_digest"])
        .collect();
    assert!(budgets.iter().all(|b| *b == budgets[0]));
    let slots = registered["slots"].as_array().unwrap().clone();
    assert_eq!(
        slots[..3]
            .iter()
            .map(|s| s["config_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fable", "astra", "sol"]
    );

    // Slot 1: refused until the panel is anchored or run disclosed as local-only.
    bench.script("fable", &[ACTIVATE.to_owned()]);
    let first = &slots[0];
    let out = PathBuf::from(first["output"].as_str().unwrap());
    let unanchored = bench.run(&slot_args(&bench, &manifest_a, first, &[]));
    assert!(
        stderr(&unanchored).contains("not anchored"),
        "{}",
        stderr(&unanchored)
    );
    assert!(!out.exists());
    let scored = bench.run(&slot_args(
        &bench,
        &manifest_a,
        first,
        &["--calibration-local-only"],
    ));
    assert!(scored.status.success(), "{}", stderr(&scored));
    assert_eq!(stdout(&scored)["termination"], "activated");
    let run = file(&out.join("run.json"));
    let adapter = &run["adapter"];
    assert_eq!(adapter["transport_class"], "process_boundary");
    assert_eq!(adapter["native_allowance_documented"], true);
    assert_eq!(adapter["vendor_maximum_verified"], false);
    assert_eq!(adapter["run_admission"]["transport"], "process_boundary");
    assert_eq!(
        adapter["run_admission"]["vendor_capability"],
        registered["configurations"][0]["capability"]
    );
    assert_eq!(run["registration"]["preregistration_anchor"], "local_only");
    assert_eq!(run["registration"]["slot_id"], first["slot_id"]);

    // A slot dispatches once: neither the same output nor another output may run it again.
    let again = bench.run(&slot_args(
        &bench,
        &manifest_a,
        first,
        &["--calibration-local-only"],
    ));
    assert!(!again.status.success());
    let mut elsewhere = first.clone();
    elsewhere["output"] = json!(panels.join("panel-a/elsewhere"));
    let moved = bench.run(&slot_args(
        &bench,
        &manifest_a,
        &elsewhere,
        &["--calibration-local-only"],
    ));
    assert!(
        stderr(&moved).contains("slot output differs from preregistration"),
        "{}",
        stderr(&moved)
    );
    assert!(!panels.join("panel-a/elsewhere").exists());

    // Slot 2: a call that outlives the registered deadline is a counted terminal outcome.
    bench.script("astra", &[json!({"stand_in":"hang"}).to_string()]);
    let timed_out = bench.run(&slot_args(
        &bench,
        &manifest_a,
        &slots[1],
        &["--calibration-local-only"],
    ));
    assert!(timed_out.status.success(), "{}", stderr(&timed_out));
    assert_eq!(stdout(&timed_out)["termination"], "terminal_model_outcome");
    let ledger =
        fs::read_to_string(Path::new(slots[1]["output"].as_str().unwrap()).join("ledger.jsonl"))
            .unwrap();
    assert!(ledger.contains(r#""reason":"timeout""#));

    // Slot 3: a failed process is quarantined and the slot stays incomplete.
    bench.script(
        "sol",
        &[json!({"stand_in":"exit","code":1,"text":"x"}).to_string()],
    );
    let quarantined = bench.run(&slot_args(
        &bench,
        &manifest_a,
        &slots[2],
        &["--calibration-local-only"],
    ));
    assert!(!quarantined.status.success());
    assert!(
        Path::new(slots[2]["output"].as_str().unwrap())
            .join("incomplete.json")
            .is_file()
    );

    // Assembly refuses an incomplete panel and lists what is missing.
    let input = protected.join("input-a.json");
    let assembled = assemble(&bench, &manifest_a, &input, &[]);
    assert_eq!(assembled.status.code(), Some(3), "{}", stderr(&assembled));
    let missing = stdout(&assembled);
    assert_eq!(missing["complete"], false);
    assert_eq!(missing["uncommitted"].as_array().unwrap().len(), 106);
    assert_eq!(missing["uncommitted"][0]["slot_id"], slots[2]["slot_id"]);
    assert_eq!(missing["uncommitted"][0]["state"], "reserved_uncommitted");
    assert!(!input.exists());

    // As a disclosed partial diagnostic the committed slots enter `v6 calibration`: the
    // timeout is counted, not quarantined, and the report says how the panel was registered.
    let partial = assemble(&bench, &manifest_a, &input, &["--allow-incomplete"]);
    assert!(partial.status.success(), "{}", stderr(&partial));
    let partial = stdout(&partial);
    assert_eq!(partial["complete"], false);
    assert_eq!(partial["slots"], 2);
    assert_eq!(partial["timeouts_by_configuration"]["astra"], 1);
    let assembled_input = file(&input);
    assert_eq!(assembled_input["slots"][1]["outcome"], "timeout");
    let evaluated = bench.cli(&["calibration", "--input", input.to_str().unwrap()]);
    assert!(evaluated.status.success(), "{}", stderr(&evaluated));
    let report = stdout(&evaluated);
    let disclosure = &report["disclosure"];
    assert_eq!(disclosure["transport"], "process_boundary");
    assert_eq!(disclosure["preregistration_anchor"], "local_only");
    assert_eq!(disclosure["anchors"]["measure"]["state"], "local_only");
    assert_eq!(disclosure["complete"], false);
    assert_eq!(disclosure["prior_exposure"], json!([]));
    assert_eq!(disclosure["supersedes"], json!([]));
    assert_eq!(
        disclosure["vendor_availability"],
        registered["vendor_availability"]
    );
    assert_eq!(disclosure["superseded"], false);
    assert!(
        disclosure["operator_attested"]
            .to_string()
            .contains("local_only")
    );

    // Every row is re-derived from its committed run: an edited row is refused, and so is
    // an omitted one.
    let edited_path = protected.join("edited-input.json");
    for (slot, field, value) in [
        (1, "outcome", json!("completed")),
        (1, "clean", json!(true)),
        (0, "generations", json!(9)),
        (0, "activated", json!(false)),
        (0, "domain_accuracy", json!(0.5)),
        (0, "input_tokens", json!(123_456_789)),
    ] {
        let mut edited = assembled_input.clone();
        edited["slots"][slot][field] = value;
        fs::write(&edited_path, edited.to_string()).unwrap();
        let refused = bench.cli(&["calibration", "--input", edited_path.to_str().unwrap()]);
        assert!(
            stderr(&refused).contains("first differing field: slots"),
            "{field}: {}",
            stderr(&refused)
        );
    }
    let mut omitted = assembled_input.clone();
    omitted["slots"].as_array_mut().unwrap().remove(1);
    fs::write(&edited_path, omitted.to_string()).unwrap();
    let refused = bench.cli(&["calibration", "--input", edited_path.to_str().unwrap()]);
    assert!(
        stderr(&refused).contains("first differing field: slots"),
        "{}",
        stderr(&refused)
    );

    // CPA and process-boundary receipts never pool, even before the bundle is reverified.
    let forged = protected.join("forged");
    fs::create_dir(&forged).unwrap();
    for entry in fs::read_dir(&out).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            fs::copy(entry.path(), forged.join(entry.file_name())).unwrap();
        }
    }
    let mut forged_run = run.clone();
    forged_run["adapter"]["provider"] = json!("global_cpa");
    fs::write(forged.join("run.json"), forged_run.to_string()).unwrap();
    let mut pooled = assembled_input.clone();
    let mut borrowed = pooled["slots"][0].clone();
    borrowed["receipt"] = json!(forged);
    borrowed["trial"] = json!(2);
    pooled["slots"].as_array_mut().unwrap().push(borrowed);
    fs::write(&edited_path, pooled.to_string()).unwrap();
    let refused = bench.cli(&["calibration", "--input", edited_path.to_str().unwrap()]);
    assert!(
        stderr(&refused).contains("cannot pool CPA and process-boundary receipts"),
        "{}",
        stderr(&refused)
    );

    // A new panel in the same root must supersede the old one, which then never dispatches.
    let manifest_b = protected.join("repo/measure-b.json");
    let unlisted = plan(
        &write_config("panel-b.json", "panel-b", &configurations, json!([])),
        &manifest_b,
    );
    assert!(
        stderr(&unlisted).contains("does not supersede"),
        "{}",
        stderr(&unlisted)
    );
    let planned = plan(
        &write_config(
            "panel-b.json",
            "panel-b",
            &configurations,
            json!([{"manifest":manifest_a,"abandonment_reason":"a slot was quarantined"}]),
        ),
        &manifest_b,
    );
    assert!(planned.status.success(), "{}", stderr(&planned));
    let registered_b = file(&manifest_b);
    let old = &registered_b["supersedes"][0];
    assert_eq!(old["panel_id"], "panel-a");
    assert_eq!(old["slot_receipts"].as_array().unwrap().len(), 3);
    assert_eq!(old["slot_receipts"][2]["commitment_sha256"], Value::Null);
    // Existing full-manifest anchors remain readable when the manifest is suitable for commit.
    let legacy_repo = protected.join("legacy-repo");
    fs::create_dir(&legacy_repo).unwrap();
    git(&legacy_repo, &["init", "-q", "-b", "main"]);
    fs::copy(&manifest_b, legacy_repo.join("measure-b.json")).unwrap();
    git(&legacy_repo, &["add", "measure-b.json"]);
    git(
        &legacy_repo,
        &["commit", "-q", "-m", "legacy full-manifest anchor"],
    );
    let legacy_remote = bench.root.join("legacy-remote.git");
    git(
        &bench.root,
        &["init", "-q", "--bare", legacy_remote.to_str().unwrap()],
    );
    git(
        &legacy_repo,
        &["remote", "add", "origin", legacy_remote.to_str().unwrap()],
    );
    git(&legacy_repo, &["push", "-q", "origin", "main"]);
    let legacy_commit = git(&legacy_repo, &["rev-parse", "HEAD"]);
    let legacy_anchor = bench.cli(&[
        "calibration-anchor",
        "--manifest",
        manifest_b.to_str().unwrap(),
        "--commit",
        &legacy_commit,
        "--repo",
        legacy_repo.to_str().unwrap(),
    ]);
    assert!(legacy_anchor.status.success(), "{}", stderr(&legacy_anchor));
    let legacy_sidecar = panels.join("panel-b/measure.panel.anchor.json");
    assert!(
        file(&legacy_sidecar)
            .get("public_preregistration_path")
            .is_none()
    );
    fs::remove_file(legacy_sidecar).unwrap();
    let stale = bench.run(&slot_args(
        &bench,
        &manifest_a,
        &slots[3],
        &["--calibration-local-only"],
    ));
    assert!(
        stderr(&stale).contains("a superseded panel never dispatches again"),
        "{}",
        stderr(&stale)
    );
    // Nor does it assemble or evaluate again, so it cannot be chosen over its replacement.
    let reassembled = assemble(
        &bench,
        &manifest_a,
        &protected.join("input-a-again.json"),
        &["--allow-incomplete"],
    );
    assert!(
        stderr(&reassembled).contains("does not supersede"),
        "{}",
        stderr(&reassembled)
    );
    let reevaluated = bench.cli(&["calibration", "--input", input.to_str().unwrap()]);
    assert!(
        stderr(&reevaluated).contains("does not supersede"),
        "{}",
        stderr(&reevaluated)
    );
    // A panel can supersede only a panel in its own panels root, where the check runs.
    let refused = plan_panel(
        &bench,
        &write_config(
            "panel-c.json",
            "panel-c",
            &configurations,
            json!([{"manifest":manifest_a,"abandonment_reason":"moved"}]),
        ),
        &protected.join("other-panels"),
        &protected.join("measure-c.json"),
    );
    assert!(
        stderr(&refused).contains("must live in the new panel's panels root"),
        "{}",
        stderr(&refused)
    );

    // Public preregistration contains only the digest; the operator manifest stays uncommitted.
    let repo = protected.join("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    let public_preregistration = repo.join("measure-b.preregistration.json");
    let generated = bench.cli(&[
        "calibration-preregister",
        "--manifest",
        manifest_b.to_str().unwrap(),
        "--out",
        public_preregistration.to_str().unwrap(),
    ]);
    assert!(generated.status.success(), "{}", stderr(&generated));
    let public_bytes = fs::read(&public_preregistration).unwrap();
    let public_value = file(&public_preregistration);
    let mut public_keys: Vec<_> = public_value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    public_keys.sort_unstable();
    assert_eq!(public_keys, ["manifest_sha256", "schema"]);
    assert_eq!(
        public_value["schema"],
        "identitybench.v6.panel-preregistration.v1"
    );
    assert!(!String::from_utf8_lossy(&public_bytes).contains(&*bench.root.to_string_lossy()));
    assert!(!String::from_utf8_lossy(&public_bytes).contains("northbank"));
    git(&repo, &["add", "measure-b.preregistration.json"]);
    git(
        &repo,
        &["commit", "-q", "-m", "public digest-only preregistration"],
    );
    let initial_commit = git(&repo, &["rev-parse", "HEAD"]);
    let anchor_public = |manifest: &Path, public: &Path, commit: &str| {
        bench.cli(&[
            "calibration-anchor",
            "--manifest",
            manifest.to_str().unwrap(),
            "--public-preregistration",
            public.to_str().unwrap(),
            "--commit",
            commit,
        ])
    };
    assert!(
        stderr(&anchor_public(
            &manifest_b,
            &public_preregistration,
            &initial_commit
        ))
        .contains("no remote-tracking ref")
    );
    assert!(
        git(&repo, &["ls-tree", "-r", "--name-only", "HEAD"])
            .lines()
            .any(|path| path == "measure-b.preregistration.json")
    );
    assert!(
        !git(&repo, &["ls-tree", "-r", "--name-only", "HEAD"])
            .lines()
            .any(|path| path == "measure-b.json")
    );
    let remote = bench.root.join("remote.git");
    git(
        &bench.root,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&repo, &["push", "-q", "origin", "main"]);

    let mut wrong_value = public_value.clone();
    wrong_value["manifest_sha256"] = json!("0".repeat(64));
    fs::write(&public_preregistration, wrong_value.to_string()).unwrap();
    git(&repo, &["add", "measure-b.preregistration.json"]);
    git(
        &repo,
        &["commit", "-q", "-m", "wrong preregistration digest"],
    );
    let wrong_commit = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    assert!(
        stderr(&anchor_public(
            &manifest_b,
            &public_preregistration,
            &wrong_commit
        ))
        .contains("public preregistration digest does not match")
    );
    fs::write(&public_preregistration, &public_bytes).unwrap();
    git(&repo, &["add", "measure-b.preregistration.json"]);
    git(
        &repo,
        &[
            "commit",
            "-q",
            "-m",
            "restore correct preregistration digest",
        ],
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    let anchor = |manifest: &Path| {
        bench.cli(&[
            "calibration-anchor",
            "--manifest",
            manifest.to_str().unwrap(),
            "--commit",
            &commit,
        ])
    };
    let anchored = anchor_public(&manifest_b, &public_preregistration, &commit);
    assert!(anchored.status.success(), "{}", stderr(&anchored));
    assert_eq!(
        stdout(&anchored)["remote_refs"][0],
        "refs/remotes/origin/main"
    );
    // An anchor follows no slot: panel A already dispatched.
    assert!(stderr(&anchor(&manifest_a)).contains("already reserved"));
    let slot_b = &registered_b["slots"][0];
    let local = bench.run(&slot_args(
        &bench,
        &manifest_b,
        slot_b,
        &["--calibration-local-only"],
    ));
    assert!(
        stderr(&local).contains("cannot run as local-only"),
        "{}",
        stderr(&local)
    );
    // The sidecar is re-verified against git wherever it is trusted. Pointed at a commit no
    // remote-tracking ref contains, or at one only a ref of no configured remote contains, it
    // admits nothing, whatever its own fields say.
    let sidecar = panels.join("panel-b/measure.panel.anchor.json");
    let original = fs::read(&sidecar).unwrap();
    assert_eq!(file(&sidecar)["off_host_proof"], false);
    assert_eq!(
        file(&sidecar)["public_preregistration_path"],
        "measure-b.preregistration.json"
    );
    // The published sidecar names its repository relative to the manifest, never by an
    // absolute host path.
    let recorded_repo = file(&sidecar)["repo"].as_str().unwrap().to_owned();
    assert!(!Path::new(&recorded_repo).is_absolute(), "{recorded_repo}");
    assert!(!String::from_utf8_lossy(&original).contains(&*bench.root.to_string_lossy()));
    // Later checks read the immutable Git object; the working copy may be changed or removed.
    fs::remove_file(&public_preregistration).unwrap();
    fs::write(repo.join("note.txt"), "kept on this host").unwrap();
    git(&repo, &["add", "note.txt"]);
    git(&repo, &["commit", "-q", "-m", "unpushed"]);
    let unpushed = git(&repo, &["rev-parse", "HEAD"]);
    let mut forged = file(&sidecar);
    forged["git_commit"] = json!(unpushed);
    fs::write(&sidecar, forged.to_string()).unwrap();
    for _ in 0..2 {
        let refused = bench.run(&slot_args(&bench, &manifest_b, slot_b, &[]));
        assert!(
            stderr(&refused).contains("no longer verifies against git"),
            "{}",
            stderr(&refused)
        );
        git(&repo, &["update-ref", "refs/remotes/ghost/main", &unpushed]);
    }
    assert!(!Path::new(slot_b["output"].as_str().unwrap()).exists());
    fs::write(&sidecar, &original).unwrap();
    bench.script("fable", &[ACTIVATE.to_owned()]);
    let scored = bench.run(&slot_args(&bench, &manifest_b, slot_b, &[]));
    assert!(scored.status.success(), "{}", stderr(&scored));
    let run_b = file(&Path::new(slot_b["output"].as_str().unwrap()).join("run.json"));
    assert_eq!(run_b["registration"]["preregistration_anchor"], "anchored");
    let input_b = protected.join("input-b.json");
    let mut forged_after_slot = file(&sidecar);
    forged_after_slot["git_blob"] = json!("0".repeat(40));
    fs::write(&sidecar, forged_after_slot.to_string()).unwrap();
    let rejected_assembly = assemble(&bench, &manifest_b, &input_b, &["--allow-incomplete"]);
    assert!(
        stderr(&rejected_assembly).contains("anchor sidecar differs from what git shows"),
        "{}",
        stderr(&rejected_assembly)
    );
    fs::write(&sidecar, &original).unwrap();
    let partial = assemble(&bench, &manifest_b, &input_b, &["--allow-incomplete"]);
    assert!(partial.status.success(), "{}", stderr(&partial));
    let evaluated = bench.cli(&["calibration", "--input", input_b.to_str().unwrap()]);
    assert!(evaluated.status.success(), "{}", stderr(&evaluated));
    let disclosure = &stdout(&evaluated)["disclosure"];
    assert_eq!(disclosure["preregistration_anchor"], "anchored");
    assert_eq!(disclosure["anchors"]["measure"]["off_host_proof"], false);
    assert_eq!(disclosure["supersedes"][0]["panel_id"], "panel-a");
    // An input that carries artifact-budget rows names its validation file relative to the
    // manifest, and evaluation still finds and re-derives it there.
    let validation = protected.join("validation.json");
    let run = json!({"manifest_sha256":"1".repeat(64),"material_sha256":"2".repeat(64)});
    fs::write(
        &validation,
        json!({"companies":[{"company":"northbank","artifact_budget":{"runs":[run,run],
            "embedded_budget_artifacts":[]}}]})
        .to_string(),
    )
    .unwrap();
    let input_c = protected.join("input-c.json");
    let with_validation = assemble(
        &bench,
        &manifest_b,
        &input_c,
        &[
            "--allow-incomplete",
            "--validation",
            validation.to_str().unwrap(),
        ],
    );
    assert!(
        with_validation.status.success(),
        "{}",
        stderr(&with_validation)
    );
    let receipt = file(&input_c)["artifacts"][0]["receipt"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(receipt.starts_with("../"), "{receipt}");
    let evaluated = bench.cli(&["calibration", "--input", input_c.to_str().unwrap()]);
    assert!(evaluated.status.success(), "{}", stderr(&evaluated));
}

/// `node examples/v6/smoke/panel.mjs calibration-next`, as the operator's loop runs it.
fn calibration_next(bench: &Bench, manifest: &Path) -> (Option<i32>, Value) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/v6/smoke/panel.mjs");
    let output = Command::new("node")
        .arg(script)
        .arg("calibration-next")
        .arg(manifest)
        .arg(&bench.driver)
        .arg("--")
        .args(bench.boundary_flags())
        .arg("--calibration-local-only")
        .output()
        .expect("node runs the smoke panel loop");
    (output.status.code(), stdout(&output))
}

/// A calibrated process-boundary slot interrupted after its last response is recovered offline
/// through `v6 recover` under its unchanged reservation, and the operator's loop continues
/// with the next registered slot.
#[test]
fn an_interrupted_calibrated_slot_recovers_and_the_panel_continues() {
    let bench = Bench::new();
    let protected = bench.protected();
    let mut configurations = probed_configurations(&bench, ANTHROPIC_ONLY);
    fill(&mut configurations);
    let panels = protected.join("panels");
    let manifest = protected.join("measure.json");
    // Without a declaration the rule selects the two-vendor roster, so the Anthropic-only
    // configurations are refused before anything is written.
    let undeclared = plan_panel(
        &bench,
        &write_config(&bench, "panel.json", "resumed", &configurations, json!([])),
        &panels,
        &manifest,
    );
    assert!(
        stderr(&undeclared).contains("not the one the registered selection rule names"),
        "{}",
        stderr(&undeclared)
    );
    // A declaration without its evidence digest is refused too.
    let mut undated = openai_declared();
    undated[0]["evidence_sha256"] = json!("");
    let unevidenced = plan_panel(
        &bench,
        &write_declaring(
            &bench,
            "panel.json",
            "resumed",
            &configurations,
            json!([]),
            undated,
        ),
        &panels,
        &manifest,
    );
    assert!(
        stderr(&unevidenced).contains("evidence file"),
        "{}",
        stderr(&unevidenced)
    );
    assert!(!manifest.exists() && !panels.join("resumed").exists());
    let planned = plan_panel(
        &bench,
        &write_declaring(
            &bench,
            "panel.json",
            "resumed",
            &configurations,
            json!([]),
            openai_declared(),
        ),
        &panels,
        &manifest,
    );
    assert!(planned.status.success(), "{}", stderr(&planned));
    let registered = file(&manifest);
    assert_eq!(
        registered["vendor_availability"],
        json!({"unavailable_vendors":["google","openai"],"declared":openai_declared()})
    );
    assert!(
        registered["configurations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["family"] == "anthropic")
    );
    let slots = registered["slots"].as_array().unwrap().clone();
    assert_eq!(
        slots[..3]
            .iter()
            .map(|s| s["config_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fable", "opus", "fable51"]
    );

    // The first slot activates, then the process dies before its checkpoint and commitment.
    bench.script("fable", &[ACTIVATE.to_owned()]);
    let out = PathBuf::from(slots[0]["output"].as_str().unwrap());
    let scored = bench.run(&slot_args(
        &bench,
        &manifest,
        &slots[0],
        &["--calibration-local-only"],
    ));
    assert!(scored.status.success(), "{}", stderr(&scored));
    let score = stdout(&scored)["score"].clone();
    let marker = PathBuf::from(format!("{}.ib-v6-registration.json", out.display()));
    let reservation = fs::read(&marker).unwrap();
    let calls = fs::read_to_string(bench.root.join("vendor-fable/calls")).unwrap();
    interrupt(&out);

    // The loop halts on the reserved, uncommitted slot instead of handing it out again.
    let (code, halted) = calibration_next(&bench, &manifest);
    assert_eq!(code, Some(3), "{halted}");
    assert_eq!(halted["slot_id"], slots[0]["slot_id"]);
    assert_eq!(
        halted["recover_argv"],
        json!([
            bench.driver.to_str().unwrap(),
            "v6",
            "recover",
            "--run-dir",
            out
        ])
    );

    // Recovery checks the registration first: an anchor that appeared after the first slot
    // of a local-only panel is refused before anything is reconciled.
    let late_anchor = panels.join("resumed/measure.panel.anchor.json");
    fs::write(&late_anchor, "{}").unwrap();
    let refused = bench.cli(&["recover", "--run-dir", out.to_str().unwrap()]);
    assert!(
        stderr(&refused).contains("anchored after its first slot"),
        "{}",
        stderr(&refused)
    );
    assert!(!out.join("reconciliation.json").exists());
    fs::remove_file(&late_anchor).unwrap();

    let recovered = bench.cli(&["recover", "--run-dir", out.to_str().unwrap()]);
    assert!(recovered.status.success(), "{}", stderr(&recovered));
    assert_eq!(stdout(&recovered)["score"], score);
    assert_eq!(
        file(&out.join("reconciliation.json"))["status"],
        "original_terminal_response_recovered"
    );
    assert!(out.join("commitment.json").is_file());
    // The one-shot reservation is untouched, and no further vendor call was made.
    assert_eq!(fs::read(&marker).unwrap(), reservation);
    assert_eq!(
        fs::read_to_string(bench.root.join("vendor-fable/calls")).unwrap(),
        calls
    );

    // The loop moves on to the next registered slot, and its printed command runs it.
    let (code, next) = calibration_next(&bench, &manifest);
    assert_eq!(code, Some(0), "{next}");
    assert_eq!(next["slot_id"], slots[1]["slot_id"]);
    // Its first call fails on the Claude CLI's mid-response server error: the calibrated slot
    // retries it once with the same request, keeps the failed attempt on record, and the
    // retry is the turn.
    let calls_before: u64 = fs::read_to_string(bench.root.join("vendor-opus/calls"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    bench.script(
        "opus",
        &[
            json!({"stand_in":"stream_fault"}).to_string(),
            ACTIVATE.to_owned(),
        ],
    );
    let argv: Vec<String> = next["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect();
    let continued = bench.run(&argv[2..]);
    assert!(continued.status.success(), "{}", stderr(&continued));
    assert_eq!(stdout(&continued)["termination"], "activated");
    let calls_after: u64 = fs::read_to_string(bench.root.join("vendor-opus/calls"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(calls_after - calls_before, 2);
    let retried_out = PathBuf::from(slots[1]["output"].as_str().unwrap());
    let ledger = fs::read_to_string(retried_out.join("ledger.jsonl")).unwrap();
    let rows: Vec<Value> = ledger
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"] == "retry_reservation")
            .count(),
        1
    );
    let classes: Vec<&Value> = rows
        .iter()
        .filter(|row| row["event"] == "classification")
        .map(|row| &row["outcome"])
        .collect();
    assert_eq!(
        classes[0],
        &json!({"outcome":"retryable_provider_fault",
            "reason":"provider_stream_fault:claude_cli_server_error_mid_response","retries_remaining":2})
    );
    assert_eq!(classes[1]["outcome"], "generation");
    assert!(!retried_out.join("incomplete.json").exists());

    // Both slots enter the evaluator as committed, registered rows of the same panel.
    let input = protected.join("input.json");
    let partial = assemble(&bench, &manifest, &input, &["--allow-incomplete"]);
    assert!(partial.status.success(), "{}", stderr(&partial));
    assert_eq!(stdout(&partial)["slots"], 2);
    let evaluated = bench.cli(&["calibration", "--input", input.to_str().unwrap()]);
    assert!(evaluated.status.success(), "{}", stderr(&evaluated));
    let report = stdout(&evaluated);
    assert_eq!(report["disclosure"]["complete"], false);
    assert_eq!(report["disclosure"]["preregistration_anchor"], "local_only");
}

#[test]
fn a_plain_native_cli_run_cannot_be_calibrated() {
    let bench = Bench::new();
    let out = bench.protected().join("attempt");
    let refused = bench.cli(&[
        "run",
        "--company",
        "northbank",
        "--native-cli",
        "claude",
        "--model",
        "claude-opus-5-5",
        "--effort",
        "high",
        "--max-output-tokens",
        "1024",
        "--calibrated",
        "--calibration-manifest",
        "unused.json",
        "--calibration-slot",
        "unused",
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(
        stderr(&refused).contains("requires --process-boundary"),
        "{}",
        stderr(&refused)
    );
    assert!(!out.exists());
}
