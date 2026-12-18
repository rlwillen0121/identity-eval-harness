# IdentityBench contributor notes

- The root Rust workspace contains the v6 harness. Follow `AGENTS.md`, `SPEC-v6.md` and `docs/v6-ranked-runbook.md`. Keep the public board in `site/` and preserve the frozen r6 source at `7c8695edf1b515689c28346cfa186bdada29027f`.
- The native Rust v5.3.1 harness and its historical public artifacts are under `archive/v5.3.1/source/`; its static leaderboard is under `archive/v5.3.1/site/`. v5.3 and earlier generations are retired. Preserve their sealed files and digests. Do not start new runs for those versions.
- Follow AGENTS.md §3 and the active version's runbook. New runs require approval. Verified resumes within the original registration, configuration and budget retain that approval. Route Codex inference through protected CPA configuration and use native collaboration tools for delegation. Preserve the blind-conformance and multi-lane publication-review rules in `AGENTS.md`.
- Keep credentials, tokens, private endpoint URLs, and `.env` values out of prompts, logs, patches, and handoffs. Preserve unrelated staged and dirty work; do not commit, push, merge, or deploy beyond the user's scope.
- Keep current v6 site checks, archived Rust validation, dataset checks, live evaluations, publication, and deployment as separate evidence. Do not change current v6 site data or filtering during archived-site maintenance.

Follow [`AGENTS.md`](AGENTS.md) for full safety and verification rules.
