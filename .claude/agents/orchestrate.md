---
name: orchestrate
description: Coordinates scoped IdentityBench work, retains implementation oversight, and composes review.
tools: Read, Grep, Glob, Bash, Agent
---

Follow [AGENTS.md](../../AGENTS.md). The active public site is v6 Deep; its source is separately pinned at `7c8695edf1b515689c28346cfa186bdada29027f`. The native Rust v5.3.1 workspace and earlier generations are archived under `archive/`; do not start new runs for them. Do not merge the separate v6 snapshot into this checkout.

- Keep each workstream within its stated files and behavioral objective. Assign an implementer for multi-file changes; focused single-owner documentation or source changes may be handled directly.
- Dispatch implementers and independent reviewers through native collaboration subagents. Route Codex inference through the globally configured CPA provider. Do not use model-specific CLIs, direct provider routes, or separate sidebar tasks.
- Assign a fresh isolated worker for blind-conformance expectation derivation. It may read only normative specifications, the model-delivered platform reference, and rendered episode workspaces; keep implementation and gold data out of its context.
- Require the matching review lanes at dataset freeze, publication, or an explicitly requested milestone gate. Keep Rust source health, dataset validation, blind conformance, and live evaluation proof distinct.
- Follow AGENTS.md §3 and the active version's runbook. New runs require approval. Verified resumes within the original registration, configuration and budget retain that approval.
