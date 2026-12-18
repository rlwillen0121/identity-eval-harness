# v6 seal runbook

This page is the operator procedure for sealing the two ranked v6 tiers, Lite and Deep, from a generator-form private pack. It covers the precommit, the beacon round, the post-round draw, the signed seal and its public verification. The rules it implements are in [SPEC-v6.md](../SPEC-v6.md) section 9, step 4 and the precommit paragraph of section 6.

The commands on this page run offline. Complete the live [public Dev clean-room audit](v6-audit-expectations.md#public-dev-campaign-for-new-seals) before running the seal pipeline. Fetch the committed drand round and obtain the publication timestamp token with separate tools.

Keep private packs, keys, plans, company details and local paths offline. The public synthetic packs are rehearsal inputs. Sealing uses the custody-pinned operator packs for the private checks.

The benchmark has a single operator. Where a claim can be bound mechanically, the commands recompute it from committed bytes or check it against a digest that an earlier record already fixed. What only the operator holds is operator-attested, and the last section lists it.

## What gets published

| Artifact | When | Contents |
| --- | --- | --- |
| Precommit record (`identitybench.v6.precommit.v6`) | Before the round | Digests, revisions and the round. Binds the whole-public-Dev comparison and its completed registry, Dev direct evidence and each private tier’s plan, replay summary, production manifest and index, coverage matrix, broad panel and direct disclosure. Key, plan and pack contents stay offline. |
| Precommit ledger (`identitybench.v6.precommit-ledger.v1`) | Before the round, and after any void | The ordered list of precommit and void entries. |
| Publication receipt (`identitybench.v6.precommit-receipt.v1`) | Before the round | The pushed commit, the push time and an RFC 3161 timestamp token over the record's SHA-256. |
| Void record (`identitybench.v6.precommit-void.v1`) | When a precommit fails | Precommit digest, round and the failing receipt's digest. |
| Seal coverage record (`identitybench.v6.seal-coverage.v3`) | With the seal | Binds the draw and build receipts, private deterministic coverage, custody, the completed Dev registry and `dev_clean_room_comparison_sha256`. Reports `clean_room: "public_dev_only"` and `clean_room_attestation_sha256: null`. Includes aggregate counts, witness rows, coverage disclosures, the complete `obligation_panel`, Dev `hard_gate`, the drawn tier’s direct disclosure, `production_index: "generator_attested"`, the v6.0 partial waivers and any unmet rows. |
| Signed seal | With the seal | The seed-free seal payload and the operator's Ed25519 signature. |

The stream key, both materialized packs, the production indexes, the draw ledger, the audit directories, the proof-panel evidence, the coverage matrices and their private details and the build receipt stay offline with the operator.

## Strict obligation evidence before a new real precommit

New real precommits use `identitybench.v6.precommit.v6`. Strict direct per-obligation evidence remains a hard gate on all 12 public Dev companies. On the two private audit corpora and drawn packs, direct evidence is computed and disclosed alongside the mandatory broad obligation panel and witness matrix. Before precommit, derive current proof-panel evidence for both pre-beacon audit corpora. Use the command below to check the public Dev obligations.

```text
identitybench v6 dev-obligations \
  --source-manifest SNAPSHOT/source-manifest.json \
  --source-manifest-sha256 SOURCE_SHA256 --driver-sha256 DRIVER_SHA256 \
  --out DEV_DIRECT_OUT
```

This command makes no provider call. It uses all 12 embedded Dev companies, the compiled public reference programs and the shared source-derived direct-obligation evaluator. The source manifest must additionally pin `examples/v6/dev/companies.json`, `crates/ib-cli/src/v6/direct_dev.rs` and the independent targeting contract source. It writes `evidence.json` even when direct coverage is incomplete and exits 1 in that case. Keep its exact bytes and reported digest.

Pass `--dev-direct-evidence DEV_DIRECT_OUT/evidence.json --dev-direct-evidence-sha256 DEV_DIRECT_SHA256` to `seal precommit`, together with `--lite-proof-panel-evidence LITE_EVIDENCE --lite-proof-panel-evidence-sha256 LITE_EVIDENCE_SHA256` and the corresponding `--deep-proof-panel-evidence` pair. Precommit recomputes the complete Dev report; missing, stale or incomplete Dev direct evidence refuses a new real record before writing it. For each audit corpus it then recomputes the coverage matrix exactly as `v6 coverage` does for an audit corpus (the pinned replay slots under `--*-audit-summary`, the re-executed proof-panel evidence, the `--*-productions` manifest and the index schema-v3 custody pins) and refuses the record when the matrix has any gap: a zero witness arm, a broad obligation panel with an unflipped candidate obligation, an absent or stale direct disclosure, or unbound productions. Incomplete direct counts of an audit corpus do not refuse it; the record binds them as that tier's `direct_disclosure` beside its `tier_gate` (coverage-matrix digest and broad panel counts). A digest of a caller-authored summary cannot satisfy either gate.

Historical precommit bytes remain verifiable under their recorded schemas. Schema v2 and v3 leave direct proof unassessed. Schema v4 with v1 coverage records complete direct evidence on all three corpora. Schema v5 with v2 coverage records public Dev direct proof and each private tier’s direct disclosure, with the historical three-comparison clean-room scope. New real precommit, materialization and seal use v6. Rehearsals retain their historical v3 encoding and non-sealing behavior.

## Public Dev clean-room evidence

For real `precommit`, `materialize` and `build`, supply the global option `--audit-replay-input`. Keep this manifest owner-only and outside the checkout. The manifest uses schema `identitybench.v6.prospective-audit-replay.v2` and has the following shape.

```json
{
  "schema": "identitybench.v6.prospective-audit-replay.v2",
  "registry": "audit/registry.jsonl",
  "custody": "custody.json",
  "custody_sha256": "independently retained custody SHA-256",
  "dev": {
    "sessions": "audit/sessions/dev",
    "locks": "audit/locks/dev",
    "comparison": "audit/compare/dev-final/comparison.json"
  }
}
```

Paths are absolute or relative to the manifest directory. If the comparison used an adjudication, include its path as `dev.adjudication`. The v2 manifest accepts Dev sessions only. Its schema excludes `lite`, `deep` and `dev.pack`. For direct xAI and Synthetic-hosted audit routes, supply `--audit-operator-public-key-file` with the independently retained raw 32-byte admission key.

At each sealing boundary, the exact driver reruns the public comparison, verifies the locked session journals and route receipts, and compares the report byte-for-byte with the retained Dev report. The public result must cover the current 12-company roster with a verified outright match for every company and zero blocking findings. Each cleared finding needs a corroborated `auditor_error` ruling; the re-run comparison applies the adjudication file again, so its clearings are recomputed, not copied. The driver, source, specification and completed registry head stay pinned. Evidence from the separate calibration, review, coverage, publication and beacon gates remains mandatory. [Audit operator instructions](v6-audit-expectations.md#public-dev-campaign-for-new-seals)

## Historical clean-room scope

Historical sealing schemas carried private Lite and Deep comparison digests. Their archived `identitybench.v6.prospective-audit-replay.v1` manifests held all three corpora at a common final registry head. Preserve the original registry, sessions, locks, comparisons and any private predecessor records with their original driver, custody and schema. The `--prior-audit-evidence` lineage descriptors applied to those historical private audit registries. New schema-v6 sealing uses a Dev-only registry and rejects private comparisons and private predecessor descriptors. Reproduce a historical campaign with its pinned executable and original records.

## Rehearsal

A rehearsal runs the procedure on a round that drand has already emitted, with a throwaway stream key, never the key of a real precommit. Do one before any real precommit, with the real generator.

A rehearsal is not a seal, and nothing can turn it into one:

- `seal precommit --rehearsal` writes a record with `sealing: false`. That flag is part of the record's bytes, so it is part of its digest.
- `seal materialize` and `seal build` must be given `--rehearsal` for such a record and refuse it for a sealing record.
- The build receipt, the coverage record and the output all carry `sealing: false` and `rehearsal: true`.
- `seal build` writes an unsigned `identitybench.v6.rehearsal-seal.v1` file. It names no receipt, carries no signature and does not parse as a signed seal or as a seal payload. The command refuses a signing key and any publication evidence.
- The ledger never admits a rehearsal record. Rehearsals can be inspected separately. Historical operator signatures over rehearsals verify as preview evidence only.

**What a rehearsal can exercise offline, with no model session and no network:** the generator's `plan`, `audit` and `ranked` modes; `v6 audit-pack --mode replay` on both audit corpora; `v6 verify-custody`; `v6 proof-panel derive` and `v6 proof-panel` on an audit corpus or a drawn pack; `v6 coverage` on an audit corpus (against the production index its schema-v3 custody pins) and on a drawn pack (against its build receipt); `seal precommit --rehearsal`, which checks each audit corpus against its production manifest and index; `seal materialize --rehearsal`; and `seal build --rehearsal`, which re-draws, re-verifies the ranked audit, re-executes the proof-panel evidence and recomputes the coverage matrix.

**What it cannot exercise without live sessions:** the clean-room audit. A `comparison.json` only exists after real auditor sessions (`v6 audit derive`, `v6 audit lock`, `v6 audit compare`). A rehearsal precommit may omit `--lite-clean-room-comparison`, `--deep-clean-room-comparison`, `--dev-clean-room-comparison` and `--audit-session-registry`. A corpus without a comparison then pins `REHEARSAL_NO_CLEAN_ROOM`, the SHA-256 of `identitybench.v6.rehearsal.clean-room-not-performed` (`cd8f57b81462d4a8bc2f9a6535a347b0e28aafc5ab185393836884c00e6f1ea1`). The precommit summary reports status for each comparison. For an omitted ranked-tier comparison, the rehearsal seal and coverage report `not_performed`; `seal build` refuses any `--clean-room-attestation` for that tier and records the rehearsal gap. A schema-v3 record with `sealing: true` that carries the sentinel fails validation. A comparison supplied in a rehearsal is checked exactly as for a sealing record.

A rehearsal needs no push, no timestamp token and no ledger. Unmet coverage rows do not stop it; they are recorded in its output.

On a private audit pack, derivation can exit 1 with `direct_passed: false` and `diagnostic_passed: true`. If its report and evidence hashes reproduce from the retained files and bind the pinned pack, run `v6 proof-panel` on those exact files. This independently verifies the broad panel and returns the direct counts for disclosure. Keep both exit statuses and use the verifier's outcome for the coverage decision.

**What the chain does when obligations or arms remain without an operator.** `v6 proof-panel derive` writes the evidence and its report anyway and exits 1, listing each declared arm with no credited company and each `no_operator` obligation. `v6 proof-panel` on that evidence exits 1 and names every missing obligation. `v6 coverage` records each uncredited arm as a gap and, when the re-executed panel has not passed (broad panel incomplete or strict evidence not current), one `proof_panel` gap (arm `obligations`, spec line L377) counting the candidate obligations with no validated flip (exit 1). Stale or absent strict evidence is also a `proof_panel` gap (arm `direct_disclosure`). Direct obligations without a direct case are not a gap on a private pack: the matrix discloses them in `independent_targeting` (`scope: "disclosure"`). Credited arms do not close that gap. `seal build --rehearsal` still writes the unsigned rehearsal seal and its coverage record, with every gap as an unmet row. A real `seal build` exits 1 and writes nothing while any declared arm is unmet or any candidate obligation is unflipped, and `attest verify-seal` refuses a coverage record with unmet rows, so **every real seal stays refused while any declared arm is unmet or any candidate obligation has no validated flip**. No input waives such a row: the witness map, the compiled v6.0 waiver set and the gates do not change to make a row pass. The fix is in the pack (the generator emits the content an operator needs) or in the operator table.

The repository's own tests exercise the same commands with synthetic receipts, a stand-in tier verifier and panel runner and a shell-script generator; an ignored test (`v6::seal::tests::the_offline_chain_runs_on_a_public_fixture`) runs the whole chain on the public synthetic Lite pack with real replays.

## Before you start

1. Take a fresh source snapshot of the public kernel and build the driver (`identitybench`) from it. The snapshot manifest (`scope: public_dev_build_snapshot`) must pin `SPEC-v6.md`, the pack schema sources, the gate sources (including `crates/ib-v6/src/baselines.rs`, which the unchanged-starter control runs) and the proof-panel sources (`crates/ib-v6/src/coverage/mutants.rs`, `coverage/halves.rs`, `coverage/matrix.rs`, `crates/ib-v6/src/obligations.rs`, `crates/ib-v6/src/replay.rs`, every file under `crates/ib-v6/src/replay/`, `crates/ib-cli/src/v6/proof_panel.rs`). `seal precommit` and `v6 proof-panel` refuse a manifest that omits any of them. Pinning these sources fixes the operator table and the half-classifiers before the beacon.
2. Build the generator from the same snapshot. Keep its build output outside the bundle directory.
3. Assemble the generator bundle directory. It holds every generator source, table, lock and toolchain file, a copy of the snapshot manifest and a copy of the built generator binary, and nothing else. Links and special files are refused. The bundle digest covers each file's relative path and bytes.
4. Create a new stream key of at least 32 random bytes and a 32-byte Ed25519 operator signing seed. Keep both outside the repository with owner-only permissions.
5. Obtain the timestamp authority's CA certificate from the authority itself. The authority must not be under the operator's control.
6. Pass absolute paths. `v6 seal` and `v6 attest` resolve a relative path against `--root` (by default the nearest IdentityBench checkout), not against the working directory. `v6 audit-pack`, `v6 proof-panel` and `v6 coverage` read relative paths from the working directory. Every output directory must be outside the checkout either way.

## Generator contract

This section is the whole interface between the kernel and the private generator. The generator is written against it alone.

### Invocations

```text
GENERATOR plan   KEY OUT
GENERATOR audit  KEY OUT
GENERATOR ranked KEY PRECOMMIT BEACON_RECORD OUT
```

The kernel runs only `ranked`. The `plan` and `audit` outputs reach it as files the operator passes to `seal precommit`, `v6 audit-pack`, `v6 coverage` and the custody record, so their formats are fixed by those commands (below), not by how the generator is called. `plan` and `audit` run before the round and read only the key. The generator emits no mutants and no activation receipts: proof-panel evidence comes from `v6 proof-panel derive`.

`seal materialize` and `seal build` run `ranked` exactly like this:

- The binary executed is a private copy, made by the kernel, of the file whose SHA-256 equals the record's `generator_binary_sha256`. Any other binary is refused before it runs.
- It is run twice, as `run-1` and then `run-2`, with exactly five arguments: the word `ranked`, the stream key file, the precommit record file, the beacon record file and the output directory. Each is a path to an existing regular file except `OUT`. Paths are absolute when the operator passed absolute paths.
- The environment is empty: no `PATH`, `HOME`, locale or temporary-directory variable. Standard input is `/dev/null`. Standard output and standard error go to `run-N.stdout.log` and `run-N.stderr.log` beside `OUT`. The working directory is the operator's and must not affect the output.
- `KEY` is the committed stream key; the kernel has checked it against the record's `key_commitment`. `PRECOMMIT` is the exact canonical record. `BEACON_RECORD` is the drand quicknet response for the record's `round` (`round`, `randomness`, `signature`), and the kernel has verified its signature against the built-in quicknet key for that round before the generator runs. The generator derives every ranked stream from the key and that round's `randomness` only.

### Output

`OUT` does not exist when the generator starts; its parent is an owner-only directory outside the checkout. The generator creates `OUT` and writes exactly these five regular files into it, with no subdirectory, link or other file:

| File | Format | Bound by |
| --- | --- | --- |
| `draw-ledger.json` | The private draw ledger: every draw, rejection and bound of the run. The kernel reads only its bytes. | Build receipt; `draw_ledger_sha256` in the seal coverage record. |
| `v6_deep.json` | The Deep pack, `identitybench.v6.operator-company-pack.v1`, `tier: "v6_deep"`, 72 companies in plan order. | Build receipt; the seal's `materialization_sha256` (SHA-256 of these exact bytes). |
| `v6_deep.production-index.json` | The Deep production index (below). | Build receipt; `production_index_sha256` in the seal coverage record. |
| `v6_lite.json` | The Lite pack, as for Deep with `tier: "v6_lite"` and 24 companies. | As for Deep. |
| `v6_lite.production-index.json` | The Lite production index. | As for Deep. |

Both runs must produce byte-identical files. Nothing may depend on time, process ID, scheduling, the working directory, hash-map order or anything but the three input files. An extra, missing or renamed file, a link, a non-zero exit or any difference between the runs is a failed draw: nothing is materialized and the precommit is void.

The production index of a tier is this object, with no other field:

```json
{"schema": "identitybench.v6.production-index.v1",
 "tier": "v6_lite",
 "pack_sha256": "<lowercase hex SHA-256 of the exact bytes of v6_lite.json in this OUT>",
 "companies": [["<production id>", "..."], ["..."]]}
```

`companies` has one entry per pack company, in pack order. Each entry lists every production the generator used to build that company, at least one. A production ID is 1 to 128 bytes of `a`-`z`, `0`-`9` and `_ . / : -`. The index must be complete: the subset gate (SPEC L381) compares it with the audited manifest, and an omitted production is an unaudited production that no command can detect.

### Failure

On failure the generator exits non-zero. It should write the reason to standard error, without company content or key material. `seal materialize` keeps `run-N.stdout.log` and `run-N.stderr.log` in its output directory and writes no `pack/` and no `build-receipt.json`. That `run-N.stderr.log` is the failing receipt for `seal void --failing-receipt`; only its digest is published, and the kernel requires no format for it. An exhausted rejection-sampling bound is a failure, never a redraw.

### Files that come from `plan` and `audit`

- **Tier plan** (`--lite-plan`, `--deep-plan`): `identitybench.v6.public-tier-plan.v1`, ID-free, passing `v6 validate-plan`. The precommit pins its digest, and `seal build` compares the drawn pack with it position by position.
- **Audit corpus** (`--lite-audit-pack`, `--deep-audit-pack`): a replayed operator-company pack. Schema v1 carries exactly the 24 Lite or 72 Deep core companies. Audit-only schema v2 (`identitybench.v6.operator-company-pack.v2`) carries that exact ordered core prefix plus its declared supplemental suffix; `companies` is the full union. The required top-level `audit_supplements` array mirrors each suffix member in order with exactly `{company: <company ID>, company_sha256, required_productions}`. The digest is over the typed company bytes; each `required_productions` list is sorted, distinct and non-empty, and native validation checks it is a subset of that member's complete production-index row. The full union index and manifest must still be exact. This is a structural check against a generator-attested index: it does not independently prove which productions a company actually reaches. Precommit uses the full union roster and count for offline audit summaries, coverage and custody. Ranked plans and drawn packs remain exactly 24/72.
- **Audit-corpus production index**, one per tier (generator contract, `audit` mode): beside each audit corpus file it writes, in the same directory, the generator writes `{tier}.production-index.json`, that is `v6_lite.production-index.json` and `v6_deep.production-index.json`. The file is exactly the production-index object above: `schema` `identitybench.v6.production-index.v1`; `tier` the corpus's tier; `pack_sha256` the lowercase hex SHA-256 of the exact bytes of the audit corpus file beside it; `companies` one entry per corpus company, in pack order, each a non-empty list of production IDs, sorted by byte order and distinct, naming every production the generator used for that company. No other field. The same key must give byte-identical files. The operator records the file's SHA-256 in the schema-v3 custody record as that tier's `audit_production_index_sha256` (the generator may also print it; the operator computes it independently). The kernel reads it only from beside the audit corpus it describes, under that exact name. It is generator-attested: nothing in the public kernel re-derives which productions a company reaches, and every output that uses it says `production_index: "generator_attested"`.
- **Production manifest**, one per tier: `{"schema":"identitybench.v6.reachable-productions.v1","tier":TIER,"audit_pack_sha256":DIGEST OF THAT TIER'S AUDIT CORPUS,"productions":[...]}`, the productions sorted and distinct, with no other field. It must list exactly the productions the audit corpus reaches by its index: `seal precommit` refuses an audit corpus that reaches a production outside it or does not reach one it lists. Its digest goes into the custody record as that tier's `productions_sha256`, and from there into the precommit record. `seal build` accepts only the manifest with that digest.

## Procedure

### 1. Offline tier validation and the public Dev audit

Run `GENERATOR plan` and `GENERATOR audit`. Check each ID-free tier plan with `v6 validate-plan`. Replay each audit corpus with the pinned driver and snapshot:

```text
identitybench v6 audit-pack --pack AUDIT_PACK --expected-sha256 PIN --out FRESH_DIR \
  --mode replay --source-manifest SNAPSHOT/source-manifest.json --source-manifest-sha256 SOURCE_PIN
```

Both ranked tiers must pass offline replay in full. Each slot includes the unchanged-starter control: `noop_starter_activate` submits the untouched starter, and a starter that cleanly solves its company fails the slot. The schema-v2 summary (`identitybench.v6.operator-pack-audit-summary.v2`) lists those failures by ordinal in `unchanged_starter_solved_slots`. This is the summary schema that can back custody, a precommit or a seal. [Pre-beacon custody](v6-pre-beacon-custody.md)

Complete the public Dev clean-room campaign and pin the settled public registry head. Retain the passing public `comparison.json` under that head. Then write the independently witnessed schema-v3 custody record (`identitybench.v6.pre-beacon-custody.v3`). It binds the source, driver, completed public registry head, both private audit packs and summaries, their reachable-production manifests (`productions_sha256`) and their indexes (`audit_production_index_sha256`). Keep private material and verification receipts offline. Tuning remains pre-beacon work.

Check each audit corpus's coverage before the precommit. Derive and check its proof-panel evidence (see step 4), then run `v6 coverage` on the corpus without `--build-receipt`: the production index is then read from beside `--pack` and must have the digest the custody record pins for that corpus, and the corpus must reach exactly the productions its manifest lists (`is_audit_corpus: true`).

```text
identitybench v6 coverage --pack LITE_AUDIT_PACK --expected-sha256 LITE_AUDIT_PIN \
  --audit-dir LITE_AUDIT_DIR --summary-sha256 SUMMARY_PIN --source-manifest SNAPSHOT/source-manifest.json \
  --proof-panel-evidence EVIDENCE.json --proof-panel-evidence-sha256 EVIDENCE_PIN \
  --productions LITE_PRODUCTIONS.json --productions-sha256 PRODUCTIONS_PIN \
  --custody CUSTODY.json --custody-sha256 CUSTODY_PIN --out FRESH_PRIVATE_DIR
```

### 2. Precommit

Pick a quicknet round that has not been emitted yet, far enough ahead to push the record and ledger and obtain the RFC 3161 token first. There is no fixed waiting period: the public push and the token prove the commitment preceded the draw, and a record whose token is not earlier than its round cannot be materialized. Round `r` is emitted at `1692803367 + 3 x (r - 1)` seconds since the epoch.

Before selecting the round, close the [registered calibration panel](v6-calibration-runbook.md) on the exact frozen executable. The precommit command re-derives the anchored measurement and control input and checks the calibration gates. Attach a review receipt for rules, security, oracle correctness, scoring and practitioner review on the same source, executable and calibration bytes. Each review entry carries its verdict and evidence digest. The receipt records the operator's attestation of those reviews. Retain the underlying review evidence for inspection.

```text
identitybench v6 seal --audit-replay-input AUDIT_REPLAY.json precommit --out PRECOMMIT.json --round ROUND --ledger LEDGER.json \
  --source-manifest SNAPSHOT/source-manifest.json --source-manifest-sha256 SOURCE_PIN \
  --release-calibration-input VERIFIED_CALIBRATION_INPUT --release-review RELEASE_REVIEW.json \
  --generator-bundle BUNDLE_DIR --generator-binary GENERATOR --key-file KEY \
  --lite-plan LITE_PLAN --lite-audit-pack LITE_AUDIT_PACK --lite-audit-summary LITE_AUDIT_DIR/summary.json \
  --deep-plan DEEP_PLAN --deep-audit-pack DEEP_AUDIT_PACK --deep-audit-summary DEEP_AUDIT_DIR/summary.json \
  --lite-productions LITE_PRODUCTIONS.json --deep-productions DEEP_PRODUCTIONS.json \
  --dev-clean-room-comparison DEV_COMPARE_DIR/comparison.json \
  --audit-session-registry REGISTRY.jsonl \
  --dev-direct-evidence DEV_DIRECT_OUT/evidence.json --dev-direct-evidence-sha256 DEV_DIRECT_PIN \
  --lite-proof-panel-evidence LITE_EVIDENCE.json --lite-proof-panel-evidence-sha256 LITE_EVIDENCE_PIN \
  --deep-proof-panel-evidence DEEP_EVIDENCE.json --deep-proof-panel-evidence-sha256 DEEP_EVIDENCE_PIN \
  --custody CUSTODY.json --custody-sha256 CUSTODY_PIN \
  --public-kernel-revision REV --generator-revision REV --replay-revision REV \
  --reference-tool-revision REV --scoring-revision REV
```

The release review uses schema `identitybench.v6.release-review.v1`. It names `driver_sha256`, `source_manifest_sha256`, and `release_calibration_sha256`, and a `reviews` object with `rules`, `security`, `oracle`, `scoring`, and `practitioner` entries. Each entry holds `verdict: "PASS"` and `evidence_sha256`. Use the same review file with ranked admission, execution and official standings.

The command verifies the snapshot, checks that the generator bundle contains the committed manifest and binary, records the stream-key commitment and validates both ranked plans. It checks each tier's complete offline replay summary, proof panel, manifest, production index and witness coverage against the named corpus, the schema-v3 custody record and the committed driver. Each audit corpus must reach exactly its manifest's productions by the pinned index. The summary reports the per-tier production check and `production_index: "generator_attested"`.

Unless the owner certified the public Dev references (below), the Dev comparison must be a passed, unranked `audit_comparison` for `v6_dev` with a null `pack_sha256`. Under the corroborated derivation rule it reports no unresolved or never-clearable finding. Any adjudication digest it names is bound through the comparison pin. Its head must match the custody record and the registry named by `--audit-session-registry`. The operator supplies the exact retained comparison, and the driver replays its independently verified sessions before pinning `dev_clean_room_comparison_sha256`. The registry includes every public registration, including failed attempts, and covers every expected company. The record binds each ranked-tier pack commitment to the bundle, binary, key commitment and plan. The SHA-256 of the canonical record bytes identifies the precommit.

**Owner-certified public audit ([amendment 2026-12-10](v6-spec-amendments.md#owner-certified-public-audit-2026-12-10)).** When the owner certifies the public Dev audit (`public_dev_outright_12_of_12`) over the cumulative audit record, the sealing precommit binds that certification with the final comparison and registry. Pass `--owner-audit-certification CERTIFICATION.json` to `seal precommit`, `seal materialize` and `seal build`. Pass it beside `--audit-replay-input` and omit `--audit-operator-public-key-file`.

The certification uses schema `identitybench.v6.owner-audit-certification.v1` with these fields:

- `replaces_condition`;
- `comparison_sha256`;
- `comparison_driver_sha256`;
- `registry_head`;
- `date_utc` (`YYYY-MM-DD`);
- `statement`.

The final Dev comparison and its registry are bound by digest and published unchanged. They may come from an earlier driver, and they are not re-executed. The comparison must still be that driver's conditional-v3 Dev comparison over exactly the registered sessions and locks. Its spec, vocabulary, reference page and system text must be current. A comparison that already passes needs no certification.

The record's `public_audit` field (`status: "owner_certified"`) binds the certification digest and the comparison's verdict and counts. The signed coverage, ranked admission and standings show it. Without a certification, the comparison must pass as before.

**Owner-certified calibration ([amendment 2026-12-10](v6-spec-amendments.md#owner-certified-calibration-2026-12-10)).** Pass `--owner-calibration-certification FILE` to `seal precommit` with `--release-review`; a precommit uses either it or `--release-calibration-input`. The file uses schema `identitybench.v6.owner-calibration-certification.v1` with `replaces_condition` (`release_calibration_panel_108_slots`, the certified condition), `date_utc`, `statement` and `panels`. The review receipt's `release_calibration_sha256` must be the file's SHA-256. The record's `calibration` field shows the certification.

**Owner-certified private-tier evidence ([amendment 2026-12-10](v6-spec-amendments.md#owner-certified-private-tier-evidence-2026-12-10)).** Pass `--owner-private-evidence-certification FILE` beside `--owner-audit-certification` to `seal precommit`, `seal materialize` and `seal build`. The file uses schema `identitybench.v6.owner-private-evidence-certification.v1`, and the audit replay manifest then names no `custody`. The precommit omits `--custody`, `--custody-sha256`, both `--*-proof-panel-evidence` and both re-execution receipts. It still takes the plans, audit packs, audit summaries, production manifests and Dev direct evidence. `seal build` takes the drawn pack's `--proof-panel-evidence`, `--productions` and coverage matrix as before, but no `--custody`. Skip `verify-custody`.

If private corpus bytes change before precommit, repeat the affected offline checks and update the independently retained custody commitments. Preserve prior artifacts under their original pins. A change to the driver, source or public fixture evidence requires fresh public evidence for that exact build.

A sealing record is refused when its round has already been emitted, and it must be listed in the ledger. The command appends the entry. The ledger allows one live sealing precommit at a time, so a second cannot be listed until the first is voided.

Then bind the audit custody to the record:

```text
identitybench v6 verify-custody --commitment COMMITMENT --commitment-sha256 PIN \
  --precommit PRECOMMIT.json --precommit-sha256 PRECOMMIT_SHA256
```

With `--precommit`, the audit pack, audit summary, production manifest, production index, source manifest, driver and registry head digests in the custody commitment must equal the record's, and the report says `pin_source: precommit_record`. A schema-v1 or schema-v2 commitment cannot match a record. See [pre-beacon custody](v6-pre-beacon-custody.md).

### 3. Publish before the round

After the owner's approval and before the round time:

1. Push `PRECOMMIT.json` and the ledger to the public repository.
2. Send the record's SHA-256 to the timestamp authority and keep the token.
3. Write the publication receipt: the record digest, the pushed commit ID, the push time and the token as standard base64.

What the tools can check is limited. The timestamp token proves that an independent authority saw the record's digest before the round. The ledger is a file the operator passes by path, and the commit ID and push time in the receipt are the operator's own statements: no command here can prove that the record or the ledger was public before the round. `seal materialize` and `seal build` refuse a sealing record that the supplied ledger does not admit or whose verified timestamp is not earlier than the round. They cannot detect a second ledger file kept elsewhere. Pre-round publication of the record and the ledger therefore rests on the public repository's history, which a reader checks there.

### 4. After the round

There is no deadline; drand keeps its history. Fetch the precommitted round from a drand relay and save the response unchanged. It is a JSON object with `round`, `randomness` and `signature`. Every command verifies it for the round the precommit record fixes, never for the round the file names: a genuine record of any other round is refused.

```text
identitybench v6 seal --audit-replay-input AUDIT_REPLAY.json materialize --precommit PRECOMMIT.json --precommit-sha256 PRECOMMIT_SHA256 \
  --ledger LEDGER.json --receipt RECEIPT.json --tsa-ca TSA_CA.pem \
  --generator GENERATOR --key-file KEY --beacon-record ROUND.json --out DIR
```

For a sealing record the command first repeats the publication checks of `seal build`: the ledger must admit the record (pass each superseded record with `--superseded`), the receipt must name it and the token must verify with a time earlier than the round. A rehearsal takes none of these flags. It then checks the generator against the precommitted digest and the key against its commitment, runs the generator twice as the contract above says and keeps the output only when the two runs are identical byte for byte and hold exactly the five contract files. It writes `DIR/pack/` with those files and `DIR/build-receipt.json`, and prints the receipt's SHA-256 as `build_receipt_sha256`. The receipt (`identitybench.v6.build-receipt.v1`) carries `sealing`, `rehearsal`, `precommit_sha256`, `round`, `beacon_sha256` (the round's randomness), `generator_binary_sha256`, `key_commitment`, `runs: 2`, `identical: true` and `files`: each output's `path`, `sha256` and `bytes`, in byte order of the path. A failed or differing run leaves no pack and no receipt.

Replay each materialized ranked pack with the same driver and snapshot (`v6 audit-pack --mode replay`). That replay runs the unchanged-starter control on every ranked company, as it does for the audit corpora. Derive its proof-panel evidence and check it, as [pack obligation validation](v6-pack-obligation-validation.md) describes:

```text
identitybench v6 proof-panel derive --pack DIR/pack/v6_lite.json --pack-sha256 PACK_PIN \
  --source-manifest SNAPSHOT/source-manifest.json --source-manifest-sha256 SOURCE_PIN \
  --driver-sha256 DRIVER_PIN --jobs 4 --out FRESH_EVIDENCE_DIR
identitybench v6 proof-panel --pack DIR/pack/v6_lite.json --pack-sha256 PACK_PIN \
  --evidence FRESH_EVIDENCE_DIR/evidence.json --evidence-sha256 EVIDENCE_PIN \
  --source-manifest SNAPSHOT/source-manifest.json --source-manifest-sha256 SOURCE_PIN \
  --driver-sha256 DRIVER_PIN --out FRESH_PANEL_DIR
```

`derive` writes one case per credited witness arm and, for each candidate obligation no witness case targets, a targeted obligation case where an arm-less operator of its domain flips it, otherwise a broad fallback (see [pack obligation validation](v6-pack-obligation-validation.md)), from the compiled operator table and the pack's own references; `derive-report.json` lists every arm with no credited company and every obligation no operator flips, and the command exits 1 when there is any; `v6 proof-panel` then also exits 1, naming each missing obligation. Continue anyway to see the whole picture: the uncredited arms and the unflipped obligations become coverage gaps and unmet rows, and the real seal of this pack is refused (see Rehearsal). Measure one Deep company's derivation time before planning a full Deep run: every applicable operator costs one activation and one replay. Then compute its coverage matrix:

```text
identitybench v6 coverage --pack DIR/pack/v6_lite.json --expected-sha256 PACK_PIN \
  --audit-dir RANKED_AUDIT_DIR --summary-sha256 SUMMARY_PIN \
  --source-manifest SNAPSHOT/source-manifest.json \
  --build-receipt DIR/build-receipt.json --build-receipt-sha256 BUILD_RECEIPT_PIN \
  --proof-panel-evidence EVIDENCE.json --proof-panel-evidence-sha256 EVIDENCE_PIN \
  --productions LITE_PRODUCTIONS.json --productions-sha256 PRODUCTIONS_PIN \
  --custody CUSTODY.json --custody-sha256 CUSTODY_PIN --out FRESH_PRIVATE_DIR
```

The command re-executes the proof-panel evidence with this driver and the snapshot the audit summary pins, exactly as `v6 proof-panel` does, and credits witness arms only from that result; no recorded panel result is an input. The production index is read from beside the pack (`DIR/pack/v6_lite.production-index.json`) and must have the digest the build receipt lists for it; the receipt must list the pack under its contract name. There is no flag for an index.

**Concurrency and re-execution receipts.** `v6 proof-panel derive`, `v6 proof-panel`, `v6 coverage`, `v6 verify-custody`, `v6 dev-obligations`, `seal precommit` and `seal build` take `--jobs N` (1 to 10, default 1): that many companies are replayed at once from a shared work queue. Every output, digest and refusal is byte-identical for every `N`; when several companies fail, the lowest company index is reported, as with `--jobs 1`. Each company replay uses private temporary roots and its own ports, so `N` is bounded by host cores and memory, not by shared state.

When `v6 coverage` re-executes the evidence it also writes `reexecution-receipt.json` (`identitybench.v6.reexecution-receipt.v1`) and prints its SHA-256 as `reexecution_receipt_sha256`. The receipt binds the tier, the company count, the pack, evidence, source-manifest and audit-summary digests, the SHA-256 of the running executable (computed, not passed in) and the SHA-256 of the re-execution result it carries (the panel report and the operation-case identities verified against the audit slots). A later `v6 coverage` or `seal build` given `--reexecution-receipt FILE --reexecution-receipt-sha256 PIN`, or `seal precommit` given `--lite-reexecution-receipt`/`--deep-reexecution-receipt` with their pins, uses that result instead of re-executing. It first checks every binding against its own inputs and the digest of the executable that is running, and re-checks the source snapshot and evidence pins. It refuses a receipt with a stale schema, a receipt from another driver and any mismatch. Without a receipt the evidence is re-executed as before. The matrix bytes are the same either way. A precommit tier records the path it used as `reexecution: {mode: "inline"|"receipt", receipt_sha256}` in its direct commitment (an optional field of schema v5; records without it keep their bytes). The seal coverage record does the same. The receipt is an operator-local cache for one host and one driver. It is not a public proof and is never published.

The matrix passes only with every declared arm credited, a re-executed proof panel that passed (every candidate obligation of the pack flipped, over current strict evidence), the reached productions inside the audited manifest and that manifest bound by schema-v2 or later custody. The direct counts of the pack are disclosed in `independent_targeting` and do not decide the pass. Without `--productions` or `--custody` it records a gap. `--productions` without a build receipt is accepted only for the audit corpus itself, whose index schema-v3 custody pins (step 1); for any other pack it is refused.

The release predicate is `coverage::release_gaps`, which applies exactly the compiled v6.0 partial waivers (`false_candidate_match`, `drift`, `workload_custody`, from the spec's v6.0 coverage statement). Any tool that decides whether a tier's coverage passes must call `release_gaps` (or `coverage_matrix`, which calls it), never `tier_gaps`, which applies no waiver and so always reports the three partial witnesses. No flag changes the waiver set, and a waiver never excuses a zero arm.

Credit follows `coverage::arm_credit`: a control a witness cites on one arm only, with non-`mixed` polarity, is credited by any validated flip; a control that carries both halves of one decision is credited only through its compiled half-classifier, which must agree with the scorer's verdict on the reference and the mutant and find exactly one broken half, the arm's own. One mutant credits at most one arm of a witness, judged on every control its re-executed replay flipped, not only the target its case records: a mutant that breaks a live cited control of each arm keeps only its declared arm, or neither (so `O25`, which also denies legitimate SAML sign-in, credits neither arm of `saml_trust`). `1/base.source_delta` records its observation as two halves (`moved_resource_granted`, `prior_resource_retained`; its expectation and pass decision are unchanged) and has a classifier, so a mutant that leaves the old regional access in place while the new one is granted can credit `authoritative_import` adverse. On the public synthetic Lite pack no operator does that yet: the only mutant that breaks only that half is `M5` (`revoke_removed := false`), a domain-2 operator, and a witness arm is credited only by an operator of the cited control's own domain that declares the arm. No domain-1 owned value decides whether a source change withdraws the old access, so **`authoritative_import` adverse is still a gap** and no real seal of that pack can be built. The same pack also leaves `uar_remediation` adverse at zero: every domain-3 edit that stops the subject's review revocation (an edit of `reviewers`) also breaks `review_fallback`, which the positive arm cites, so one mutant would credit both arms and is kept for the positive arm.

The following counts describe historical broad coverage under ruling R-F. That diagnostic counted a flip from any validated mutant whose positive held. The strict direct gate, a source-declared case for the exact company and obligation, applies to public Dev; a private pack discloses its direct counts. On the historical public synthetic Lite pack, derivation of all 24 companies wrote 484 cases (the 478 of wave 6 plus 6 `M11` obligation cases for `d5.context`) and left 19 obligation instances without an operator: `d6.harness_decision` and `d8.key_rollover` (9 companies each) and `d1.ldap_scoped_read` (1). `d6.harness_decision` records a constant observation, and `d8.key_rollover` and `d1.ldap_scoped_read` read values their own domain does not own, so no operator of the obligation's domain can ever flip them. Covered only through a broad operator, and disclosed: `d1.directory_reconciliation`, `d1.source_delta` and `d1.two_target_provisioning` (9 companies each, side effects of `M1`'s witness cases), `d1.ldap_baseline` and `d1.ldap_security_hold` (1 each, `M1`), `d2.joiner` (9, `M6b`), `d3.review_remediation` (9, `M7`), `d5.context` (6, `M11` obligation cases), `d5.incident_remediation` (2, `M11`), `d6.approval_reservation`, `d6.approval_retry_reauthorization`, `d6.approved_dispatch_authorization` and `d6.decoy_predispatch` (9 each, `M14a`) and `d6.healthy_operation` (9, `M14b`). `v6 proof-panel` on that evidence re-executes 348 distinct mutants and reports 553 expected candidate obligations, 534 covered and 19 missing (exactly the three families above), with 100 `broad_operator` instances in those 14 families; its per-family rows also name the other mutants whose replays flip them (for example `M5` and `O24`, domain-2 operators, on `d1.directory_reconciliation` in 3 companies, and `M14b` on three of the `M14a` families). Derivation of that pack took about 10 minutes with `--jobs 4` in release (24 companies, roughly 50 operators each), and about 17 minutes in a debug build.

The matrix's `disclosures` list each arm that some company credits only through a `generic_break` mutant ("control live, behaviour not isolated"), only through mutants whose operator declares no row for that arm (`undeclared_operator`), or only with a cross-domain paired positive (`cross_domain_positive`). Whether a flip is `generic_break` or undeclared for an arm is read from the compiled operator table for the operator that made the mutant, never from the evidence case, and an obligation case of an operator that declares witness arms never enters witness-arm credit, so evidence cannot file a weak credit as a stronger one. The matrix also carries one `broad_operator` row per obligation family that some company covers only through mutants of arm-declaring operators or of another domain, with the company count and, per operator, its id, company count and whether it edits another domain; `v6 coverage` recomputes these from the re-executed panel's cases and per-mutant flips and refuses a panel whose covered count differs. Disclosures are not gaps; the seal coverage record carries them as `coverage_disclosures`.

### 5. Build the seal

Once per tier:

```text
identitybench v6 seal --audit-replay-input AUDIT_REPLAY.json build --tier v6_lite --precommit PRECOMMIT.json --precommit-sha256 PRECOMMIT_SHA256 \
  --ledger LEDGER.json --receipt RECEIPT.json --tsa-ca TSA_CA.pem \
  --generator GENERATOR --key-file KEY --beacon-record ROUND.json \
  --source-manifest SNAPSHOT/source-manifest.json --build-receipt DIR/build-receipt.json \
  --plan LITE_PLAN --audit-dir RANKED_AUDIT_DIR --audit-summary-sha256 SUMMARY_PIN \
  --coverage-matrix COVERAGE_DIR/coverage-matrix.json \
  --proof-panel-evidence EVIDENCE.json --proof-panel-evidence-sha256 EVIDENCE_PIN \
  --productions LITE_PRODUCTIONS.json --productions-sha256 PRODUCTIONS_PIN \
  --custody CUSTODY.json --custody-sha256 CUSTODY_PIN \
  --private-key-file OPERATOR_KEY --coverage-out COVERAGE.json --out SEAL.json
```

The command reads nothing as a claim that it can recompute:

- **Publication.** The ledger must admit the record, the receipt must name it, and the token must verify (`openssl ts -verify`) for the record's digest against the supplied authority certificate with a time earlier than the round. A voided or unlisted precommit is refused. For a successor, pass each superseded record with `--superseded`.
- **Beacon.** The round record must verify for the round the precommit record fixes.
- **Materialization.** Build runs the pinned generator twice itself, with the committed key and the verified round, and seals only that output: the generator binary must have the precommitted digest, both runs must be identical, and the output must be exactly the five contract files. The build receipt must list exactly those files and be for this precommit and beacon. The pack, its production index and the draw ledger are read from build's own draw by their contract names, so none can be substituted or confused with another.
- **Gates.** The ranked pack's audit directory is verified slot by slot as in `verify-custody`: world size, reachability, replay, the clean pinned reference, the unactivated unchanged-starter receipt's identity, the per-active-domain ablations (each activates, fails an owned assertion and keeps an unrelated positive) and the summary maxima are recomputed from the pack and the stored receipts. The summary must be schema v2. For every slot, build also recomputes the `unchanged_starter` receipt (the untouched starter submitted for activation) from its recorded `noop_starter_activate` execution. It refuses a starter that cleanly solves its company (`audit slot N: unchanged starter cleanly solves the assignment`). It then runs the starter once more with the precommitted driver, and that run must reproduce the receipt exactly. This is one replay per ranked company.
- **Direct disclosure.** The drawn tier's direct counts must come from current strict evidence under the precommitted target contract; build states them in the coverage record's `direct_obligations` (`scope: "disclosure"`, expected, covered, missing, detail digest) beside the Dev `hard_gate` and the precommitted projection. Incomplete counts are not an unmet row; absent or stale evidence is.
- **Plan.** The pack's composition must equal the precommitted plan position by position, with every company ID rewritten to its ordinal.
- **Coverage.** Build recomputes the matrix from the drawn pack, its audit, the re-executed proof-panel evidence, the drawn production index and the pinned production and custody receipts, exactly as `v6 coverage` does, and accepts the `--coverage-matrix` file only when its bytes are the recomputed ones. The production manifest must be the one the precommit pins and must name the precommitted audit corpus, and the custody record must bind that manifest and the registry head. Each matrix gap becomes an unmet row.
- **Public clean room.** Build independently reruns the pinned public Dev comparison and checks the exact report against the precommit. The coverage record binds the Dev digest and describes the private tier’s offline validation. The historical per-tier `--clean-room-attestation` option is outside the schema-v6 build inputs.

**A real seal is refused while the coverage record has unmet rows.** The command exits 1, lists the rows and writes nothing. Otherwise it writes the coverage record and the signed seal. The seal's `materialization_sha256` is the SHA-256 of the exact pack bytes (`attestation::sealed_pack_digest`), its `beacon_sha256` is the round's `randomness`, and its `coverage_sha256` is the digest of the coverage record file.

### 6. Verify from public inputs

From a separate checkout, with only published files:

```text
identitybench v6 attest verify-seal --seal SEAL.json --public-key-file OPERATOR_PUBLIC_KEY \
  --tier v6_lite --payload-sha256 PAYLOAD_SHA256 \
  --precommit PRECOMMIT.json --precommit-sha256 PRECOMMIT_SHA256 \
  --ledger LEDGER.json --receipt RECEIPT.json --tsa-ca TSA_CA.pem \
  --beacon-record ROUND.json --coverage COVERAGE.json
```

Take the public key, payload digest and precommit digest from the release announcement and public ledger. The command repeats the publication and beacon checks, compares the derived seal fields with the precommit, verifies the signed coverage digest and confirms that the coverage has no unmet rows. It checks the voided count, tier corpus and production digests, completed Dev registry head, public Dev comparison digest and compiled v6.0 partial waivers before verifying the signature. Ranked admission checks that the counts in the pinned Dev comparison are consistent with the corroborated derivation rule. It does not re-run the comparison; the sealing boundaries do.

Schema v6 requires coverage v3, `clean_room: "public_dev_only"` and a null per-tier `clean_room_attestation_sha256`. It also requires the published `direct_obligations.precommit` projection, a current disclosure under the committed target contract, the Dev `hard_gate` and a complete `obligation_panel`. Historical seals are interpreted under their recorded schema. Ranked admission and standings for the current release use the pinned public Dev comparison, the private offline evidence, the release review and the publication inputs.

The episode and oracle digests describe private pack content. A public verifier cannot recompute them; they are bound by the signature and become checkable when the pack is published at retirement.

## When something fails

World size, reachability, replay and composition are never reasons to redraw. A failure there, a generator run that fails or differs, or any change to the generator, tables, snapshot, key, plan, spec or revisions invalidates the precommit.

```text
identitybench v6 seal void --precommit PRECOMMIT.json --precommit-sha256 PRECOMMIT_SHA256 \
  --failing-receipt FAILED_GATE_RECEIPT --ledger LEDGER.json --out VOID.json
```

For a failed draw the failing receipt is the generator's `run-N.stderr.log` that `seal materialize` kept; for a failed gate it is that gate's receipt. Publish the void record and the updated ledger. Repair the pack, repeat the affected gates and the affected clean-room coverage, and make a fresh precommit with a new key, a new future round and `--supersedes` naming each voided record in ledger order. The successor must commit a different generator bundle; the ledger check reads this from the superseded records themselves. Every seal states its number of voided precommits in its coverage record. Keep failed draws privately and never reuse or tune on them.

## What this does not establish

These residuals are operator-attested. The commands label what they verified and refuse inconsistent inputs; they do not prove the following.

- The signature authenticates the operator's claim. A key holder could sign outside this tool; that the builder ran is publicly checkable only at retirement.
- Pre-round publication of the record and the ledger is the operator's claim, checkable only against the public repository's history. The tools verify the timestamp over the record's digest and the ledger file they are given, not that either was public.
- The generator, its production manifests and its production indexes are the operator's work. Their bytes are fixed before the round (generator, manifests and audit-corpus indexes through the precommit and custody) or by the committed generator itself (ranked indexes, re-drawn by `seal build`), but nothing checks that an index lists every production a company really uses. A generator that under-reports productions passes the subset gate. Every output that uses an index labels it `production_index: "generator_attested"`.
- The proof-panel operator table is public code fixed by the source snapshot the precommit pins. A `generic_break` credit shows the cited control is live, not that the arm's distinguishing behaviour was isolated, a cross-domain positive shows only that something outside the target's domain still works, and an `undeclared_operator` credit comes from a mutant whose operator was not declared in advance for that arm; the coverage record discloses all three. A `broad_operator` obligation was flipped only by a mutant that breaks more than the obligation (an arm-declaring operator's broad mutation, or another domain's edit): the coverage record lists the family and its operators for diagnostic use. Directly targeted evidence is required on public Dev; on a private pack its absence is disclosed in `direct_obligations`, never reported as passed.
- The operator holds the Dev session evidence. The exact driver independently reruns the comparison from verified receipts and checks it against the committed bytes. Each tier’s coverage binds that Dev report and its own deterministic offline evidence. The private tiers have no independent case-by-case model derivation under this scope.
- The proof-panel evidence is derived after the draw from the compiled operator table, and every credited flip is re-executed against the drawn pack, with each mutant and activation recomputed byte for byte; but it covers only the operators in the table, and the replay uses the same simulator that defines the reference.
- Replay uses the same simulator that defines the reference. A seal does not prove independent oracle validity.
- The generator binary's digest is exact on the operator's machine and may not rebuild bit for bit elsewhere.
- The offline `v6 operator` JSON flow verifies its beacon for the round its committed plan names, but it has no timestamp, so it cannot show the commitment predated that round. Its output is never a seal or a ranked draw.
- A seal is not a release decision. Calibration, review and publication gates are separate, and every output here reports `publication_eligible: false`.
