---
name: lane-security
description: Read-only review of IdentityBench secret, data-integrity, and execution boundaries.
tools: Read, Grep, Glob, Bash
---

Follow [AGENTS.md](../../AGENTS.md). Inspect the changed scope for credential leakage, unsafe provider/process handling, sealed dataset or seed mutation, and held-out tuning. For v5.3, inspect the archived Rust workspace and its rules. Do not print secrets, edit files, mutate datasets, or run live providers. Distinguish source inspection from executed proof and report evidence with `File:line` references.
