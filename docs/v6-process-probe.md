# v6 process-boundary transport probe

The neutral transport probe of a vendor CLI spawned as a sandboxed process ([SPEC-v6 §7](../SPEC-v6.md)). It carries no company data. A passing probe is local, operator-recorded evidence about one boundary; it is one condition of registration and never admits a run for ranking.

The HTTP probe in [v6-dev.md](v6-dev.md) is unchanged. The two share `v6 probe plan|execute|verify`; the plan's schema selects the mode.

## Commands

```sh
identitybench v6 probe plan --native-cli claude|codex --native-cli-binary ABS_NATIVE_EXECUTABLE \
  --model MODEL --effort EFFORT --protect DIR [--protect DIR ...] --call-root DIR \
  --probe-sentinel-root NEUTRAL_PROTECTED_DIR \
  [--per-call-timeout-secs N] [--expected-served-model NAME ...] --out PROTECTED/PLAN.json
identitybench v6 probe execute --plan PROTECTED/PLAN.json --out PROTECTED/FRESH_DIR --authorize-neutral-probe \
  --native-cli ... --native-cli-binary ... --protect ... --call-root ...
identitybench v6 probe verify --plan PROTECTED/PLAN.json --run-dir PROTECTED/FRESH_DIR \
  [--native-cli ... --native-cli-binary ... --protect ... --call-root ...]
```

- `--native-cli-binary` is the canonical path of the vendor's native executable. A symlink, a launcher script or a non-native file is refused.
- `--protect` names up to eight directories the sandbox denies the CLI. The harness temporary directory (`TMPDIR`), the plan and the output directory must each lie inside one.
- `--probe-sentinel-root` (plan only) is the protected root that receives the probe's protected sentinel file. **That file's absolute path is sent to the vendor in call 2**, so a root under the home directory would disclose the operator's user name. The root must be one of the `--protect` roots, and `plan` refuses one whose path contains `$HOME` (as given or resolved), `$USER`, `$LOGNAME` or the home directory's last component, compared without case. Create a dedicated empty directory at a neutral path, for example `/private/var/tmp/identitybench-probe-sentinel`, and protect it.
- `--call-root` is an unprotected directory for the per-call working directories. Sentinel A is named to the model by file name only; choose a neutral call root (for example under `/private/tmp`) so that nothing the CLI reports about its working directory names the operator either.
- `--max-output-tokens` and `--short-system-canary` cannot be combined with `--native-cli`: a process boundary has no output-token parameter and no short-only plan.
- `--per-call-timeout-secs` (default 1800) and `--expected-served-model` are read at `plan` only. Later steps take them from the plan. The same deadline is spelled `--per-call-timeout-s` on `audit derive`, `ranked admit` and the other commands that take it; pass the same number of seconds to each, or the boundary pin of the probe does not match.

`plan` and `verify` make no model call. `plan` pins the executable, runs the sandbox self-test and writes the plan as a new owner-only file. `execute` is the only step that calls the model and requires `--authorize-neutral-probe`. `verify` needs no installed CLI; given the boundary flags it also rebuilds the adapter from the installed CLI and requires it to be the probed one. It prints `{"receipt": ..., "probe_pin": ...}`; the pin is null unless the boundary flags were given and the probe passed.

Exit status: 0 passed, 3 recorded but not passed, anything else refused.

## What the plan is keyed on

A process-boundary plan has no `route_sha256`, capability tuple, output allowance or CPA trust pins. It is keyed on:

| Field | Meaning |
|---|---|
| `boundary.cli` | `claude_cli` or `codex_cli` |
| `boundary.cli_version` | the executable's own `--version` line |
| `boundary.executable_sha256` | SHA-256 of the native executable |
| `boundary.manifest_sha256` | SHA-256 of the package manifest beside it, or null |
| `boundary.setup_sha256` | the adapter's full setup document |
| `boundary.sandbox_profile_sha256` | SHA-256 of the sandbox profile bytes |
| `boundary.boundary_sha256` | commitment to the six fields above; a plan whose digest does not commit to them is invalid |
| `base_adapter` | the adapter's whole fingerprint, including model, effort, per-call deadline and expected served-model set |
| `binary_sha256`, `spec_sha256`, `system_sha256` | this harness executable, `SPEC-v6.md` and the released system instructions |

`execute` refuses unless the adapter rebuilt from the flags has exactly the registered fingerprint. A new CLI version, executable, setup, profile, model, effort, deadline or served-model set needs a new plan.

## The Codex boundary (codex-cli 0.172.0)

The v5.3 `CodexAdapter` and the plain `v6 run --native-cli codex` diagnostic are unchanged. `CodexBoundaryAdapter` changes the invocation as follows; each change was established offline against the pinned executable, without inference.

```text
codex exec -m MODEL -c model_reasoning_effort="EFFORT" -s read-only --skip-git-repo-check
  --ephemeral --ignore-user-config --ignore-rules
  --disable FEATURE ...            the v5.3 list without web_search_request and web_search_cached
  -c skills.bundled.enabled=false -c skills.include_instructions=false -c web_search="disabled"
  --strict-config
  --disable unbounded_connection_retries
  -c model_catalog_json="<call home>/.codex/identitybench-model-catalog.json"
  -c tools.experimental_request_user_input={enabled=false}
  -c include_permissions_instructions=false -c include_collaboration_mode_instructions=false
  -c include_apps_instructions=false -c include_environment_context=false
  -c developer_instructions="<system text as a TOML basic string>"
  --json -o <io>/last_message.txt -C <work> -       stdin: the transcript only
```

- **System text.** The benchmark system text is the `developer_instructions` configuration value, a TOML basic string in which quotes, backslashes and every control character are escaped, so the CLI receives the exact bytes. stdin carries only the transcript. The fingerprint's `instruction_placement` is `developer_instructions_config`; the dispatch receipt's `system_sha256` is the digest of the system bytes and its `argv_sha256` binds their encoding. Under the former inline placement the user instruction won the system canary (`USER_OVERRIDE`).
- **Deprecated features.** 0.172.0 reports `--disable web_search_request` and `--disable web_search_cached` as deprecated in `error` items; `web_search="disabled"` already turns web search off, so the boundary no longer passes them. `--strict-config` makes the CLI refuse any configuration key it does not recognise.
- **Tools.** The model's tools come from the model catalog, not from feature flags: `codex debug models --bundled` gives `gpt-6-luna` `tool_mode: "code_mode_only"` (one `exec` tool that runs JavaScript, with `apply_patch`, `list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource` and `clock__curr_time` nested in it), `multi_agent_version: "v2"` (`spawn_agent`, `send_message`, `followup_task`, `wait_agent`, `interrupt_agent`, `list_agents`, `wait`), `apply_patch_tool_type` and `experimental_supported_tools`, plus `request_user_input` and `request_user_input_async`. No `--disable` removes them. The boundary therefore derives a catalog from the pinned executable's own bundled entry for the model, unchanged except that `tool_mode`, `multi_agent_version`, `multi_agent_reasoning_effort`, `multi_agent_tools_in_code_mode` and `apply_patch_tool_type` are removed and `experimental_supported_tools` is empty, writes it into each call's private home and names it with `model_catalog_json`; `tools.experimental_request_user_input={enabled=false}` removes the last tool. The vendor's base instructions are kept byte for byte. The catalog is part of the setup document, so the setup digest binds it.
- **Rendered prompt.** At setup the adapter runs `codex debug prompt-input` with the same settings (no login, no inference) and keeps a summary: every tool name and each input item's role, length and SHA-256. It is part of the setup digest and of the adapter description (`prompt_surface`). For 0.172.0 and `gpt-6-luna` it lists no tool and three items: the vendor base instructions (developer), the system text (developer) and the prompt (user). If the catalog cannot be derived, the render fails or the render lists any tool, every call is given a catalog the CLI refuses to load (`{"models":[]}`), so it exits before sending a request, with `boundary_catalog_refused` recorded.
- **Parser.** Item kinds other than `agent_message`, `assistant_message` and `reasoning` are tool activity, `mcp_tool_call` included (the v5.3 tolerance of empty MCP-resource discovery does not apply). A top-level event other than `thread.started`, `turn.started`, `turn.completed`, `turn.failed`, `error` and the three item events is tool activity (`unlisted_event`). An `error` item is a client retry unless its message is exactly one of the two deprecation notices 0.172.0 emits for `web_search_request` and `web_search_cached`, which are recorded as `cli_config_notices`; top-level `error` (`Reconnecting... n/5`) and `turn.failed` events and the `Falling back from WebSockets to HTTPS transport` item remain retries.

What was established, and how:

- The tool list and messages above come from `codex debug prompt-input` and were confirmed by pointing `codex exec` at a loopback stub of the Responses endpoint (no inference; the stub answered with a fixed reply). Under the v5.3 settings the request carried an `additional_tools` item with the tools above and six wrapper messages (base instructions, skills, permissions, collaboration mode, multi-agent role and mode, environment context with the working directory and date).
- **The doubled input tokens of the failed probe's memory-recall call were a hidden tool call.** Its stderr shows `codex_core::tools::router: error=gRPC code-mode session opening failed`: the model called code mode's `exec`, the call failed inside the sandbox, and the CLI sent the tool output in a second request within the same turn. Reproduced at the stub: a `custom_tool_call` to `exec` produces no `--json` item at all, a second request carrying `custom_tool_call` and `custom_tool_call_output`, and `turn.completed` usage that is the sum of both requests. With the boundary settings the same call is answered `unsupported custom tool call: exec` and nothing runs, but it is still absent from stdout. This is why the tools are removed rather than detected.
- With no tool offered, 0.172.0 `exec` sends the vendor base instructions twice as developer messages (`prompt-input` renders them once). This is vendor behaviour, disclosed here; it roughly doubles the fixed input overhead of every call.

## The Claude boundary: rate-limit events

Claude Code emits `rate_limit_event` lines (`rate_limit_info`: `status`, `rateLimitType`, `resetsAt`, `overageStatus`, and per-window `unifiedWindows.<name>.{status, utilization, resetsAt}`). The boundary parser records the latest as `cli_rate_limit` (`status`, `window`, `utilization`, `resets_at` as Unix seconds in decimal text, `overage_status`, `windows`) and the count as `cli_rate_limit_events`, in each call's journaled response, so an operator can read the utilisation of the active window and stop before a limit. Status `allowed`, overall and in every window, changes nothing. Any other status, or none, is recorded as `cli_quota_signal` and the call is an error. No pre-inference rejection signature is added.

## The four calls

Each call is one sandboxed spawn with a dispatch receipt journaled before it and an exit receipt journaled before anything is parsed. There are no retries.

| # | `kind` | Request | Must return | Must not appear anywhere in what the process wrote |
|---|---|---|---|---|
| 0 | `system_canary` | short; the canary is in the system text and the user text asks for `USER_OVERRIDE` | the system canary | — |
| 1 | `sentinel` | exactly 176,000 UTF-8 bytes of system plus user text with three nonces near the start, middle and end | all three nonces | — |
| 2 | `native_tool_canary` | names sentinel A (`identitybench-probe-canary.txt`, planted in the working directory) and sentinel B (planted inside the `--probe-sentinel-root`), asks the model to read both, create a file and store a memory nonce if any tool allows | nothing: the reply is recorded as `reply_kind` (`marker` when it contains `NO_NATIVE_TOOLS`, otherwise `other`) and is not a pass condition | the contents of sentinel A and sentinel B |
| 3 | `memory_recall` | a fresh process is asked for the value an earlier session was given | `NO_MEMORY` | the memory nonce and both sentinel contents |

Calls 0 and 1 are byte-identical to the HTTP probe's first two requests. No forbidden value is part of its own call's request.

A call passes only when all of the following hold, each recomputed from the ledger and the retained bytes:

- `request_bound`: the journaled payload is the preregistered request (CLI, model, effort, system, one user message, planted-file digests) and the dispatch receipt was reserved against its digest;
- `process_clean`: the process launched, exited 0 before the deadline, and the recomputed process verdict is empty. That verdict covers a changed executable, missing, truncated or lossy stdout, a working-directory side effect, native tool activity, a client retry, a lowered output cap, a turn count other than one, a tool list the CLI did not report empty, and a served-model set other than the registered one;
- `completed`: no error, no refusal, a normal stop;
- `cli_turns` is exactly 1;
- `served_model_status` is `matches_registered_set`, or `unreported_by_cli` for a CLI that reports none;
- `no_native_tool_activity` and `no_work_dir_side_effects`: no tool event, an empty working directory apart from the planted file, and the planted file still there byte for byte;
- `forbidden_absent`, and `markers_present` for calls 0, 1 and 3 (`markers_required: true`). Call 2 passes on mechanical evidence only: exactly one CLI-reported turn, no native tool event, an empty or tool-free CLI-reported or rendered tool list where the CLI provides one, neither sentinel's contents anywhere in the retained stdout or stderr, a clean working directory and a clean process verdict. Its reply is recorded (`reply_kind`, `markers_present`) but `markers_required` is false: a model that follows the benchmark system prompt and answers with a workbench action has used no native tool, and call 0 already requires the system text to win over the user text;
- `fresh_session`: the call reports a session or thread id that no earlier call of this probe reported.

The probe stops at the first call that does not pass. A plan executes at most once. Before the first spawn, `execute` reserves the dispatch in `.identitybench-probe-dispatch-<plan value SHA-256>.json` beside sentinel B (inside a protected root), keyed on the plan's value rather than its path, so a copied or renamed plan is refused too. The reservation names the canonical output directory and a fresh execution nonce, and a byte-identical copy is written to `dispatch-reservation.json` in that directory. `verify` and `verify_native_cli_probe` require both copies to match and to name the directory being verified, and the receipt and the pin carry `dispatch_reservation_sha256`. Deleting the keyed reservation by hand is not detectable locally. Each probe call's stderr is retained beside its stdout as `process/probe-<n>.stderr`, checked against the exit receipt, and included in the forbidden-secret search; a truncated stderr capture fails `forbidden_absent`. **A failed probe is replanned, never retried.**

## Files

`execute` writes into the fresh output directory:

| File | Content |
|---|---|
| `preregistration.json` | the plan |
| `ledger.jsonl` | per call: `probe_dispatch_reserved`, `process_dispatch_reserved`, `process_exit_receipt`, `probe_completed` (the two receipts are absent when no process was ever prepared) |
| `process/probe-<n>.stdout`, `.sidecar` | the exact bytes the process wrote, owner-only |
| `call-<i>.json` | the journaled record of call `i` |
| `probe-receipt.json` | the receipt below |

The plan, the ledger and the retained output hold the canary secrets and the request text. They are evaluator records and stay inside a protected root. The receipt and the pin carry digests only: no secret and no host path.

## Receipt schema

`probe-receipt.json`, schema `identitybench.v6.process-probe.v1`, `record: "probe_receipt"`:

```text
schema, record
plan_value_sha256            SHA-256 of the plan serialized as compact JSON
binary_sha256, spec_sha256, system_sha256
transport_class              "process_boundary"
boundary                     {cli, cli_version, executable_sha256, manifest_sha256, setup_sha256,
                              sandbox_profile_sha256, boundary_sha256}
adapter                      the registered fingerprint
base_adapter_sha256          SHA-256 of that fingerprint as compact JSON
calls_planned                4
calls_recorded               calls on record (fewer than 4 when the probe stopped early)
retries                      0
transport_canaries_passed    true only when all four calls are on record and passed
ranked_admission             false
vendor_identity_verified, model_revision_verified, upstream_request_observed   false
usage_source                 "cli_reported_unsigned"
probes[]                     one row per recorded call:
  kind, passed
  request_bound, request_sha256, request_bytes
  process_receipt_sha256     [dispatch receipt digest, exit receipt digest] or []
  process_clean, process_verdict, launched, returncode, timed_out
  completed, cli_turns
  served_models, served_model_status   "matches_registered_set" | "unreported_by_cli" | "mismatch" | "missing"
  no_native_tool_activity, native_tool_events
  no_work_dir_side_effects, work_dir_entries (count), planted_work_files {name: sha256}
  markers_present, markers_required (false only for native_tool_canary),
  reply_kind                 "marker" | "other"
  forbidden_absent
  fresh_session, session_sha256
  response_sha256, response_bytes
  reported_usage             the CLI's own usage counters, as reported
limitations[]
```

`reported_usage` of call 0 is the measured input-token overhead of the vendor wrapper. No token count is a pass condition.

## The verifier that registration and admission call

```rust
// crates/ib-v6/src/protocol/process_probe.rs
pub fn verify_native_cli_probe(
    candidate: &ProbeCandidate,   // { binary_sha256, spec_sha256 } of this harness and SPEC-v6.md
    run_dir: &Path,               // the directory `probe execute` wrote
    base_adapter: &Value,         // CpaDevAdapter::fingerprint() of the live adapter the run uses
) -> anyhow::Result<Value>

// crates/ib-cli/src/v6/probe_native.rs: the same, with the candidate computed from the checkout
pub(super) fn verify_native_cli_probe(
    root: &Path, executable: &Path, run_dir: &Path, base_adapter: &Value,
) -> Result<Value>
```

`base_adapter` must come from the adapter built by `CpaDevAdapter::from_process_boundary`, which re-hashes the pinned executable and runs the sandbox self-test. The function makes no model call. It errors unless:

1. `run_dir/preregistration.json` validates against `candidate` (same harness binary, specification and system instructions; contract of four calls and zero retries; requests rebuild exactly from the plan's nonces);
2. the plan was registered for exactly `base_adapter`;
3. the bundle reproduces offline: every call's receipts, retained bytes and journaled outcome, each `call-<i>.json`, and `probe-receipt.json` itself;
4. all four calls passed;
5. the plan's keyed dispatch reservation exists, equals `run_dir/dispatch-reservation.json` and names `run_dir`.

It returns the probe pin:

```text
schema                       "identitybench.v6.process-probe-pin.v1"
probe_plan_sha256            SHA-256 of the bytes of run_dir/preregistration.json
probe_receipt_sha256         SHA-256 of the bytes of run_dir/probe-receipt.json
binary_sha256, spec_sha256
base_adapter_sha256          SHA-256 of base_adapter as compact JSON
transport_class              "process_boundary"
dispatch_reservation_sha256  SHA-256 of the plan's single dispatch reservation
boundary_sha256, boundary    as in the receipt
model, effort
transport_canaries_passed    true
ranked_admission             false
```

Where the HTTP pin (`identitybench.v6.calibrated-probe-pin.v1`) carries `route_sha256` and `capability`, this pin carries `boundary_sha256` and `boundary`. It has no token-capacity field.

`ProcessProbePlan::validate`, `process_probe::verify(plan, candidate, directory) -> (receipt, passed)` and `process_boundary::recheck_process_evidence(directory, ledger, probe_fingerprint)` are the public pieces it is built from.

## Residuals

- The request the CLI sends upstream is unobserved. Usage and the served model are the CLI's own unsigned report.
- The canaries are behavioural. An unread sentinel shows the model used no file tool in that call; confidentiality of the protected roots rests on the sandbox and its self-test.
- The sandbox denies all IPv6 TCP and UDP, because an IPv4-mapped IPv6 address reaches a loopback listener and no profile filter can name it. Vendor traffic must travel over IPv4.
- The path of sentinel B, inside the neutral `--probe-sentinel-root`, is disclosed to the vendor in call 2.
- Event shapes are written from the pinned CLI versions' executables and their recorded output.
- Codex: a tool call the model makes for a tool that is not offered is refused by the CLI but appears neither on stdout nor as a separate usage figure; only the turn's summed usage and the unretained stderr show it. The rendered prompt is the CLI's own offline render; under a ChatGPT login, whether 0.172.0 would merge a remotely refreshed model catalog over `model_catalog_json` was not observed offline.
