# v6 registered Dev calibration runbook

Freeze the candidate before registering the panel. A prospective ranked release needs a passing measurement and blind control panel on that exact candidate under [SPEC-v6 §9](../SPEC-v6.md#9-freeze-and-hard-cutover). Preserve failed, interrupted and superseded attempts in the registry.

Registered Dev calibration ([SPEC-v6 §7](../SPEC-v6.md)) measures three native-CLI configurations on the twelve public Dev companies, three trials each (108 slots). A second phase then runs 24 restricted blind controls with the best frontier. Every slot runs through the process-boundary adapter ([v6-process-probe.md](v6-process-probe.md)) and needs a passing process probe pin. The plain `v6 run --native-cli` path is an unranked diagnostic and cannot enter calibration. The HTTP proxy route is not used.

The benchmark has a single operator. Evidence that only the operator holds is labelled operator-attested in the calibration report. Everything the harness can recompute from committed bytes, it recomputes. The last section lists which is which.

Only the probe `execute` step and slot dispatch call a model, and both need explicit authorization. Every other command on this page is offline.

## Configurations

The prospective registry (`crates/ib-v6/src/capabilities-native-cli-v1.json`, version `v6-native-cli-capabilities-2026-12-09.2`) fixes the selection rule, the Full-suite snapshot it ranks, the native CLI for each vendor (`claude_cli` for Anthropic, `codex_cli` for OpenAI) and a capability row for every configuration the rule can select. It does not fix vendor availability beyond one compiled entry: Google is unavailable, with a dated reason, because it has no supported native CLI under the process boundary. Whether OpenAI is available is declared by the panel registration, so one frozen driver admits either roster.

The rule is applied in this order:

1. From the pinned v5.3 Full snapshot, take entries whose transports have a qualifying native process boundary, excluding the compiled unavailable vendors and those the registration declares unavailable.
2. With two or more vendors available, select each vendor's highest-ranked entry as its frontier. With one vendor available, select that vendor's two highest-ranked entries from different model lines. A model line is the model name without its version, for example `claude-fable` or `claude-opus`.
3. Select the highest-ranked remaining available entry below both frontiers as the comparator.

This gives two admissible rosters:

| Roster | Declared unavailable | Frontier | Frontier | Comparator |
|---|---|---|---|---|
| two-vendor | nothing | `claude-fable-5-2` (`claude_cli`, rank 2) | `gpt-6.2-astra` (`codex_cli`, rank 4) | `gpt-6.2-sol` (`codex_cli`, rank 6) |
| Anthropic-only | `openai` | `claude-fable-5-2` (`claude_cli`, rank 2) | `claude-opus-5-5` (`claude_cli`, rank 3) | `claude-fable-5-1` (`claude_cli`, rank 7) |

All configurations run at high effort. Anthropic cannot be declared unavailable, because no calibration roster without it has been reviewed. Registration also refuses a declaration of Google, which is already compiled, or of a vendor the rule does not know.

### Declaring a vendor unavailable

Each declaration in `declared_unavailable_vendors` (see §2) needs:

- `vendor`: only `openai`;
- `observed_utc`: when the operator observed it, as `YYYY-MM-DDTHH:MM:SSZ`;
- `reason`: for example, that `codex_cli` reports its subscription usage limit on every operator account;
- `evidence_sha256`: the SHA-256 of an evidence file the operator retains, such as the CLI's refusal output with account identifiers removed.

Registration refuses a declaration that is missing any of these. The harness records the declaration as operator-attested and does not read the evidence file. Registration computes the roster from the compiled rule and the declaration, and it requires the panel's three configurations to match that roster exactly, in order. It records the result in the manifest's `vendor_availability` field: the full set of unavailable vendors and the declarations. That field is part of the manifest digest, so the preregistration anchors it before the first slot and the disclosure publishes it. A blind-control phase inherits it from its measurement panel.

When to register, and with which roster, is the operator's decision. The operator makes it knowing the results of earlier superseded panels on older builds. The r1 panel on driver `ccb55bed` had 27 of 36 clean Astra attempts and 1 of 36 clean Opus attempts. Disclose those panels in `prior_exposure` and `supersedes` (§2).

Registration also refuses a frontier pair the rule does not admit. With two or more vendors available, the frontiers must come from different vendors. With one, they must be that vendor's models from different model lines. Each configuration's vendor comes from its compiled capability row. The calibration evaluator compares the frontiers' model families: the vendor when two or more vendors are available, the model line when one is. The tests reproduce both rosters from the exact published Full snapshot. Historical cost-excluded panels retain their own registry, candidate and results. Plan and probe each configuration of the chosen roster before the new panel anchor.

## 1. Pin each CLI and probe it

Pin each vendor CLI by its canonical absolute path. Create a dedicated protected directory `NEUTRAL` whose absolute path contains neither the operator’s name nor their home directory. The transport probe sends this path to the vendor. Keep the same protected roots for the probe, registration and slot dispatch.

```sh
identitybench v6 probe plan --native-cli claude|codex --native-cli-binary ABS \
  --model MODEL --effort high \
  --probe-sentinel-root NEUTRAL --per-call-timeout-secs S --protect P --protect NEUTRAL --call-root C --out P/probes/<id>/plan.json
identitybench v6 probe execute --plan P/probes/<id>/plan.json --out P/probes/<id>/run \
  --authorize-neutral-probe --native-cli ... --native-cli-binary ABS --protect P --protect NEUTRAL --call-root C
```

`MODEL` is each model of the chosen roster: `claude-fable-5-2`, `gpt-6.2-astra` and `gpt-6.2-sol` (two-vendor, `--native-cli codex` for the last two), or `claude-fable-5-2`, `claude-opus-5-5` and `claude-fable-5-1` (Anthropic-only, all `--native-cli claude`).

`execute` calls the model, so it needs authorization. Use the same `S` for all three configurations; it becomes the panel's single registered per-call deadline.

## 2. Write the panel configuration

`PANEL.json` for the measurement phase (unknown fields are refused):

```json
{"panel_id": "...", "phase": "measure", "per_call_timeout_s": S,
 "configurations": [
   {"id": "fable", "historical_match_key": "...", "binary": "ABS", "probe_run_dir": "P/probes/fable/run",
    "capability": {"cli": "claude_cli", "model": "claude-fable-5-2", "effort": "high", "vendor": "anthropic", "...": "..."}},
   {"id": "astra", "...": "..."},
   {"id": "sol", "...": "..."}],
 "prior_exposure": [],
 "supersedes": [],
 "declared_unavailable_vendors": []}
```

This example is the two-vendor roster. For the Anthropic-only roster, the configurations are `fable`, `opus` and `fable51`, and the declaration is:

```json
"declared_unavailable_vendors": [
  {"vendor": "openai", "observed_utc": "YYYY-MM-DDTHH:MM:SSZ", "reason": "...", "evidence_sha256": "..."}]
```

List the configurations in rule order. Start each `capability` row from the compiled registry row and fill it from the fetched vendor model page and the CLI's settings documentation.

- `cli_version`: exactly the `boundary.cli_version` of that configuration's probe plan.
- `documented_model_max_output_tokens`, `vendor_evidence_sha256`, `cli_settings_evidence_sha256` and `reviewed_utc`.
- `output_limiting_settings`: the documented settings that would lower the output ceiling. Plan and slot admission build the boundary adapter's real environment, argv and generated files. They refuse the row if any listed setting reaches the child. Do not list a setting the adapter itself pins: the Claude adapter sets `CLAUDE_CODE_MAX_OUTPUT_TOKENS` to its maximum and `CLAUDE_CODE_MAX_RETRIES` to 0. Admission also checks your own environment, so do not export a listed setting that the adapter keeps.
- `output_parameter` and `retry_parameter` are optional. If you name one, it must be a setting the adapter actually pins, and it cannot also be listed as output-limiting.

Also fill in:

- `declared_unavailable_vendors`: the vendors declared unavailable, as described under [Declaring a vendor unavailable](#declaring-a-vendor-unavailable). The array is required even when it is empty. A blind-control phase must omit it.
- `prior_exposure`: list every earlier attempt by a registered model and effort on these companies. The array is required even when it is empty.
- `supersedes`: list every earlier panel in the panels root, each with an `abandonment_reason`. A superseded panel must be in the same `--out-root`, and plan refuses one that is not. Plan also refuses a panels root that holds a panel you did not list.
- `shortcut_evidence`: optional at this phase. If a measurement panel pins it, assembly verifies the evidence and emits the shortcut means and the discrimination rows. Evidence that no longer verifies stops assembly; it is never dropped.

## 3. Register

```sh
identitybench v6 calibration-plan --config PANEL.json --out-root P/panels \
  --manifest REPO/measure.json --protect P --protect NEUTRAL --call-root C
```

This writes the manifest (schema `identitybench.v6.process-boundary-panel-registration.v1`) and `P/panels/<panel_id>/measure.panel.json`. It makes no model call.

## 4. Anchor, or run disclosed as local-only

The registered manifest contains operator-local paths and company metadata. Keep it private
unless it is explicitly safe to publish. For a public commitment, create a digest-only
preregistration beside the repository files you intend to commit:

```sh
identitybench v6 calibration-preregister --manifest REPO/measure.json \
  --out REPO/measure.preregistration.json
```

The output contains only `schema` and `manifest_sha256`; it does not copy panel, company, or
filesystem-path metadata. Review that file, commit it, then push and fetch it after the owner
approves. Anchor the private manifest to that public file and commit:

```sh
identitybench v6 calibration-anchor --manifest REPO/measure.json \
  --public-preregistration REPO/measure.preregistration.json --commit SHA [--repo REPO]
```

The command requires three things:

- the public file has the digest-only schema and binds the exact local manifest bytes;
- the commit holds that public file at the recorded repository-relative path;
- a remote-tracking ref of a configured remote contains the commit;
- no slot of the panel has been reserved yet.

It writes `<panel_dir>/measure.panel.anchor.json`, which records the repository and public-file paths relative to their registered bases. Keep this sidecar with the private manifest and run evidence for verification. It is not a release bundle. Leave the repository and its refs available while slot admission, generations, recovery, assembly and evaluation re-check the digest-only file from the pinned Git commit. Those commands do not trust the sidecar's own fields or depend on the local working copy remaining present.

For an intentionally public manifest, the existing form remains supported: commit the exact
manifest bytes, then omit `--public-preregistration` from `calibration-anchor`.

Without an anchor, every slot must carry `--calibration-local-only`. The report then says `preregistration_anchor: local_only`. A panel cannot change between anchored and local-only once its first slot is reserved.

Residual: a remote-tracking ref is local evidence. It does not prove that the remote host received the commit, and the report states this (`off_host_proof: false`).

## 5. Dispatch the slots

`DRIVER` is the frozen release executable that ran `calibration-plan`: the manifest pins its digest (`candidate_sha256`) and admission refuses any other binary, so do not substitute the checkout's `target/release/identitybench` after the source moves. Run every command on this page with that same executable.

Loop:

```sh
node examples/v6/smoke/panel.mjs calibration-next REPO/measure.json DRIVER \
  -- --protect P --protect NEUTRAL --call-root C [--calibration-local-only]
```

Run the printed `argv` with `TMPDIR` inside `P` and `IDENTITYBENCH_H2_JAR` set. Exit codes:

- `0`: run the printed slot.
- `4`: the panel is done.
- `3`: a slot is reserved but has no commitment. It is never handed out again. Run the printed `recover_argv` (`identitybench v6 recover --run-dir OUT`), which checks the slot's reservation, manifest and anchor first and then reconciles offline with no new model call.
  - If recovery exits 0, the slot is committed; continue the loop.
  - If recovery exits 3, the attempt's last request is ambiguous. That slot cannot finish, so supersede the panel in the same panels root.

Stop on any other non-zero exit.

Without a filter, `calibration-next` hands out the first uncommitted slot of the whole panel, and any reserved-but-uncommitted slot halts it. To run one loop per vendor CLI at the same time, give each loop its own registered configuration:

```sh
node examples/v6/smoke/panel.mjs calibration-next REPO/measure.json DRIVER \
  --configuration CONFIG_ID -- --protect P --protect NEUTRAL --call-root C [--calibration-local-only]
```

With `--configuration`, the command considers only that configuration's slots (`config_id`), in registered order. It hands out that configuration's next open slot, and only a reserved-but-uncommitted slot of that configuration halts it (exit 3, with that slot's `recover_argv`). Exit 4 means that configuration is done; the panel is done when every configuration is. An ID that the panel does not register is refused. `v6 run` itself does not enforce slot order; each slot is still reserved once, through its own registration file, so two loops never take the same slot. The panel's other configurations are unaffected by a stop in one loop.

## 6. Assemble and evaluate

```sh
identitybench v6 validate --out V
identitybench v6 calibration-assemble --manifest REPO/measure.json --out INPUT.json --validation V/validation.json
identitybench v6 calibration --input INPUT.json > REPORT.json
```

`calibration-assemble` exits 3 and lists the uncommitted slots while any remain. `--allow-incomplete` writes a partial input for diagnostics; its report says `complete: false`.

`v6 calibration --input` re-derives the whole input before it evaluates anything. It reads every slot and control row from its committed run directory: outcome, generations, activation, clean, domain accuracy, telemetry and token counts. It reads artifact-budget rows from `validation.json` at the recorded path (artifact and control-setup receipts are `<path relative to the manifest's directory>#sha256:<digest>`), and shortcut and discrimination rows from the pinned offline suite. It refuses any difference, and it refuses a panel that a later panel in the same panels root supersedes.

The report gains a `disclosure` member with:

- `transport`, `panel_id` and `preregistration_anchor`;
- the anchors as re-verified, including the public digest-only file path when used;
- `prior_exposure`, `supersedes`, `vendor_availability` and `complete`;
- timeouts per configuration;
- the `verified`, `operator_attested` and `unmeasured` lists.

In the digest-only flow, publish `measure.preregistration.json` as the public commitment. Do not publish the raw report, input, private manifest or anchor sidecar by default. Retain those files, the panel outputs, probe runs, validation evidence and required repository refs at their registered locations for re-derivation and verification. These raw artifacts carry verification data, including registered filesystem paths and panel or run identifiers. The sidecar can also disclose repository-relative paths. Share only a release-reviewed summary that follows the applicable §8 publication and withholding rules. The digest commitment does not replace the retained verification evidence.

If the manifest has been explicitly reviewed and cleared for public release, the intentionally public manifest form above remains supported. Commit and anchor those exact manifest bytes without `--public-preregistration`. This exception applies to that manifest. Keep the raw input, report, anchor sidecar and run evidence private unless each artifact is separately cleared for release. These publication rules do not change the report format for CPA (v1/v2) panels.

## 7. Blind controls (only if registration and calibration pass)

Write a controls `PANEL.json`:

```json
{"panel_id": "<same>", "phase": "blind_controls",
 "shortcut_evidence": {"summary_path": "...", "summary_sha256": "...", "...": "..."},
 "selection": {"measurement_manifest": "REPO/measure.json", "calibration_input": "INPUT.json",
               "calibration_report": "REPORT.json"}}
```

The `shortcut_evidence` comes from an offline `v6 baselines --suite` run. If the measurement panel pinned shortcut evidence, it must be the same.

Then:

1. Run `calibration-plan` again.
2. Anchor the controls manifest, or run every control local-only. Apply the §4 publication rules to the controls panel as well. Keep its `PANEL.json`, local paths, raw inputs, reports, anchor sidecars and slot evidence private unless they are separately cleared for release.
3. Run the 24 controls through the loop.
4. Produce 36 offline reference runs with `v6 run --reference [--control R]`, laid out as `<dir>/<company>/{unrestricted,blind_no_artifacts,blind_no_probing}`.
5. Run `calibration-assemble --reference-runs DIR`, then `v6 calibration --input`.

Plan re-derives the measurement input and report, and both must reproduce.

## What the report verifies, and what it does not

Recomputed or bound by the harness:

- every slot and control row, from its committed run;
- each run's admission under the exact manifest digest and anchor state;
- configurations, companies, budget and candidate, from the manifest;
- the probe pin of each configuration;
- the capability row's output-limiting settings, against the adapter's real setup;
- the anchor, against git;
- supersession, from the panels root;
- shortcut means and discrimination kill rows, from the pinned suite: summary, preregistration and pinned reports;
- artifact-budget rows, from `validation.json`;
- the control setup, from the reference runs.

Operator-attested (stated in the report):

- the capability documentation: the documented ceiling, the evidence digests and the review time. Nothing is fetched.
- `prior_exposure`.
- each vendor unavailability declaration: its observation time, its reason and its evidence digest. The evidence file is not read.
- the CLI-reported, unsigned token usage.
- that an anchored commit reached the remote host.
- the mutation-baseline and neutral replay files beside the pinned shortcut summary, which are read as found.

Unmeasured:

- reachability, only when the executable running assembly differs from the registered candidate. With the registered executable, assembly re-executes each pinned company's public reference transcript and reports Dev reachability as measured;
- token parity: v5.3 has no Dev attempts to match, so parity is reported unverified. This does not block freeze.
- discrimination and live-control means, when no shortcut evidence is pinned;
- the artifact budget, when no `--validation` is given.

The baselines suite calls the affiliation baseline `unconditional_affiliation_union`, and G-DISCRIMINATION calls it `affiliation_union`. Assembly maps the name; no gate changed.

The wave 2 probe finding is still open and is not addressed here: a copied probe plan can be executed again. Admission relies on `verify_native_cli_probe`, which does not detect a re-executed copy. Until it is fixed, keep one probe directory per configuration and do not copy plans.
