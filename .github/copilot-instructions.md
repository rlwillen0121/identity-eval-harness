# IdentityBench pull request reviews

Read AGENTS.md and the relevant version's public specification. Prioritize concrete regressions introduced by the diff. Identify the affected code, the condition that triggers the problem, its impact and a focused test or fix. Avoid style-only comments.

## Benchmark integrity

- Keep the v6 Deep public board in site/ separate from archived generations. Check that changes preserve the pinned source and the provenance of published results. Flag changes to sealed datasets, seeds or digests, and any use of held-out cases for tuning.
- Trace changed publication logic from the public aggregate through ranking, charts and downloads. Verify that partial runs stay off the board and that eligibility and replay requirements match the applicable specification. Check that model variants and effort levels remain distinct.
- Check raw scores, safety penalties, display transformations, denominators, rounding and ties against the published formula. Treat zero and missing values separately. Confirm that ranks and labels agree across views.
- For resume and verification changes, check that completed work survives retries, each company is counted once and incompatible configurations cannot be combined. Preserve the recorded harness version and evidence for each segment. Check claims of unchanged scoring against replay evidence.

## Security and dependencies

- Treat model output, imported data and pull request metadata as untrusted. Check escaping in rendered HTML, URLs and scripts, and safe handling of paths and workflow inputs.
- Flag credentials, private suite material, raw traces and private endpoints entering commits, logs, build artifacts or public pages. Describe any exposure without repeating sensitive values.
- Check workflow token permissions, action commit pins and isolation of untrusted changes from secrets and deployment rights. Review manifest and lockfile changes together for unexpected sources, new install scripts, known advisories and runtime compatibility.
- Keep review offline with respect to benchmark providers. Never run paid evaluations, request private data or change publication state as part of review. Distinguish local checks from verified CI, replay and deployment evidence.
