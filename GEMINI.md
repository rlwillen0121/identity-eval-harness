# IdentityBench contributor notes

- The root Rust workspace contains the v6 harness. Follow `AGENTS.md`, `SPEC-v6.md` and `docs/v6-ranked-runbook.md`. Keep the public board in `site/` and preserve the frozen r6 source at `7c8695edf1b515689c28346cfa186bdada29027f`.
- The native Rust v5.3.1 workspace is preserved under `archive/v5.3.1/source/`, with the historical board under `archive/v5.3.1/site/`. v5.3 and earlier are retired; preserve their seals and digests and do not start new runs for them.
- Follow AGENTS.md §3 and the active version's runbook. New runs require approval. Verified resumes within the original registration, configuration and budget retain that approval. Use protected CPA configuration for Codex inference and native collaboration tools for delegation. Preserve blind-conformance and multi-lane publication-review requirements.
- Keep credentials, tokens, private endpoint URLs, and local environment values out of prompts, output, logs, patches, and handoffs. Preserve unrelated work and do not commit, push, merge, or deploy beyond the user's scope.
- Report source health, offline dataset checks, site behavior, live evaluation, publication, and deployment separately. Do not change current v6 site data or filtering while maintaining the archived leaderboard.

Follow [`AGENTS.md`](AGENTS.md) for full repository policy and verification commands.
