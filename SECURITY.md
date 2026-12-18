# Security policy

## Supported surface

The supported surface includes the Rust v6 workspace, the v6 Deep site and its model-level aggregate data. The frozen v6 implementation is separately pinned at commit [`7c8695edf1b515689c28346cfa186bdada29027f`](https://github.com/rlwillen0121/identity-eval-harness/tree/7c8695edf1b515689c28346cfa186bdada29027f). The retired native Rust v5.3.1 workspace is preserved under [`archive/v5.3.1/source/`](archive/v5.3.1/source/) for offline reproduction; it does not receive new live evaluations. Earlier generations are historical artifacts.

For a site or public-results issue, include the page URL, aggregate snapshot date, and affected model if relevant. Keep private run records and credentials out of reports.

## Reporting a vulnerability

Use GitHub private vulnerability reporting on this repository: open the Security tab, select Advisories, and choose Report a vulnerability. Include the affected version, reproduction steps, expected impact, and a minimal example with secrets removed. Do not put credentials or exploit details in a public issue.

## Data handling

- Public result downloads contain approved model-level aggregates only. Per-company data, raw traces, private run records, and detailed failure breakdowns remain offline.
- Archived sealed datasets and source-pinned digests are immutable. Do not inspect or copy private benchmark material.
- Never commit credentials, bearer or OAuth tokens, `.env` values, private endpoint URLs, or API keys.
