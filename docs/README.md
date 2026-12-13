# IdentityBench documentation

The public site presents v6 Deep results. The native Rust CLI in this checkout remains v5.3 (`identitybench v53`). These are separate sources and contracts. Publishing the v6 model-level aggregate does not change its `publication_eligible: false` value or the frozen v6 eligibility rules. See the [site guide](../site/README.md) for score interpretation, public fields, and local preview checks.

## Public v6 Deep results and source

| Topic | Reference |
| --- | --- |
| Public v6 Deep board and downloadable aggregate | [Leaderboard](https://identitybench.ai/), [live JSON](https://identitybench.ai/data/v6-deep.json), [checked-in JSON](../site/data/v6-deep.json), [site guide](../site/README.md) |
| Frozen v6 r6 source snapshot | [Source commit](https://github.com/rlwillen0121/identity-eval-harness/commit/7c8695edf1b515689c28346cfa186bdada29027f), [v6 specification](https://github.com/rlwillen0121/identity-eval-harness/blob/7c8695edf1b515689c28346cfa186bdada29027f/SPEC-v6.md), [evaluation design](https://github.com/rlwillen0121/identity-eval-harness/blob/7c8695edf1b515689c28346cfa186bdada29027f/docs/v6-evaluation-design.md), [ranked runbook](https://github.com/rlwillen0121/identity-eval-harness/blob/7c8695edf1b515689c28346cfa186bdada29027f/docs/v6-ranked-runbook.md#standings), [frozen retail rates](https://github.com/rlwillen0121/identity-eval-harness/blob/7c8695edf1b515689c28346cfa186bdada29027f/pricing/v6-pricing-2026-12-09.json) |

## Native Rust v5.3 harness

| Topic | Reference |
| --- | --- |
| Build and public-suite validation quickstart | [Project README](../README.md) |
| Frozen v5.3.0 contract and protocol | [SPEC-v5.3.md](../SPEC-v5.3.md) |
| v5.3.1 scoring, eligibility, and publication rules | [Scoring addendum](v531-scoring-addendum.md) |
| v5.3 suite roles, seals, validation, and anti-leakage | [Dataset card](../datasets/README.md) |
| v5.3 protocol freeze and seal digests | [Freeze record](v53-freeze-record.md) |
| v5.3 clean-room conformance method | [Blind audit](v53-blind-audit.md) |
| Contributor, operator, and publication boundaries | [AGENTS.md](../AGENTS.md) |
| v5.3 result artifact index | [Reports README](../reports/v53/README.md) |

## Historical v5.2 and earlier references

These pages describe retired native Rust v5.2 and earlier benchmarks. They are preserved for historical reproduction and are not current v5.3 CLI instructions or v6 site sources.

| Historical topic | Reference |
| --- | --- |
| v5.2 commands and gate semantics | [RUST.md](RUST.md) |
| v5.2 workspace and trust boundaries | [ARCHITECTURE.md](ARCHITECTURE.md) |
| v5.2 dataset and release procedure | [RELEASE.md](RELEASE.md) |
| v5.2 specification and freeze record | [Archive](../archive/README.md), [`archive/specs/v5.2/`](../archive/specs/v5.2/) |
| v5.2 blind-audit and review records | [`v52-blind-audit.md`](v52-blind-audit.md), [`v52-review-dispositions.md`](v52-review-dispositions.md), [`v52-hardening-round2.md`](v52-hardening-round2.md) |
| Retired v1–v5.1 specifications, datasets, and results | [Archive](../archive/README.md) |
