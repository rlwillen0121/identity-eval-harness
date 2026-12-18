---
name: adversarial-review
description: >-
  Use for read-only multi-lane reviews at IdentityBench dataset freeze,
  publication, and explicitly requested milestone gates.
---

# Multi-Lane Adversarial Review (`review`)

Use this skill at dataset freeze and publication gates, at a requested milestone gate, or when the user asks for an adversarial review. Keep routine local iteration focused. Dispatch all lanes through native collaboration tools; Codex inference uses the configured global CPA provider. Do not use model-specific CLIs, direct provider routes, or separate sidebar threads.

## Version scope

- **Archived v5.3:** Review historical Rust under [`archive/v5.3.1/source/crates/`](../../../archive/v5.3.1/source/crates/) against [`SPEC-v5.3.md`](../../../archive/v5.3.1/source/SPEC-v5.3.md) and its sealed suites under `archive/v5.3.1/source/datasets/v53/`. Use only for historical maintenance or user-requested offline reproduction; do not start new provider evaluations.
- **Earlier retired generations:** Archival artifacts only under [`archive/`](../../../archive/README.md), with exact reproduction tags recorded there.
- **Active v6:** Review the root Rust workspace against `SPEC-v6.md` and the v6 runbooks. Preserve the [frozen r6 source](https://github.com/rlwillen0121/identity-eval-harness/tree/7c8695edf1b515689c28346cfa186bdada29027f) for historical reproduction.

## Lanes

- **`lane-rules` (always):** Check agent instructions, normative specifications, and changed files for scope and version contradictions. Keep structured NHI and AI-agent governance within the versions whose contracts include it. Generic SOC/SIEM/EDR, firewall/network response, unstructured prompt-injection or jailbreak testing, and moderation are prohibited in every version.
- **`lane-security` (always):** Check secret handling, provider/process boundaries, sealed data and seed integrity, provenance, and development-only tuning. Separate observed controls from unverified claims.
- **`lane-oracle` (for archived v5.3 implementation changes):** Run read-only deterministic checks for the exact candidate: seal (`G-SEAL-V52`), gold-replay and negative-mutation (`G-GOLD-REPLAY-V52`), anti-oracle (`G-ANTI-ORACLE-V52`), and `--double-build` determinism (`G-DET-V52`) via `identitybench v53 validate` from the archived source workspace.
- **`lane-blind-conformance` (for archived v5.3 schema, generator, engine, runtime, or scoring changes):** Use a fresh isolated worker. It may read only the archived v5.3 specification, model-delivered platform reference, and rendered episode workspaces while deriving results. It must not inspect implementation, gold configurations or traces, or oracle datasets during derivation. Compare through `G-BLIND-V52` only after the reference is frozen.
- **`lane-stats` (for scoring, calibration, bootstrap, or report changes):** Audit the statistical and execution-validity gates from raw artifacts. Keep provider errors, parse failures, and turn-limit terminations separate.

Keep hidden lane instructions private unless an audit transcript is requested. Record each lane's exact inputs, candidate head, proof, and verdict. Report actionable findings with severity and file/line evidence. Do not claim milestone sign-off with unresolved P0/P1 findings or actionable P2 findings.
