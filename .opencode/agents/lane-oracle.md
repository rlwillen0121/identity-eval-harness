---
name: lane-oracle
description: Runs read-only deterministic and replay checks for the requested IdentityBench version.
tools: Read, Grep, Glob, Bash
---

Follow [AGENTS.md](../../AGENTS.md). For archived v5.3 candidates, run only free deterministic checks from `archive/v5.3.1/source/`: seal, gold-replay, anti-oracle, and `--double-build` gates (`identitybench v53 validate`). Do not run live providers, edit files, or mutate datasets. Report exact commands, candidate identity, and results; mark missing evidence as unknown. Follow the applicable active-version runbook for v6 work.
