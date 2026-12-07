# IdentityBench v5.3 leaderboard site

`identitybench.ai` serves the **sole current public ranking**, the 96-scenario `v53_full` board (`k = 1`) adopted under the [v5.3.1 publication rules](../docs/v531-scoring-addendum.md#full-suite-publication). The site builds from `reports/v53/confirmatory.json` and `datasets/v53/v53_full/SEAL.json`. The original 48-scenario `v53_core` board is historical; see [`reports/v53/README.md`](../reports/v53/README.md).

## Rebuild & verify

```sh
node scripts/import-v53-run.mjs --confirmatory <native-full-leaderboard-dir> --published-on YYYY-MM-DD
node site/build.mjs
node site/build.mjs --check
node --test "site/tests/*.test.mjs"
```

Preview locally from `site/` with `npx wrangler@4 dev`. Deployment is unchanged: Cloudflare Workers Builds deploys `site/` on every push to `main` (and preview URLs on branches).

## v6 verified results preview

The [v6 results preview](v6-results.html) is separate from the current v5.3.1 leaderboard. It contains an operator-reviewed aggregate from a historical fixed-round rehearsal seal. The operator independently replayed all 72 sealed companies using a scope-adjusted verifier, confirming that legacy metadata incorrectly labeled the sealed slots as public Dev. This is not an official ranking; formal v6 publication and cutover remain pending. Each seal and scoring revision is a separate board. The recorded standings digest identifies the exact native verification output, and the withheld-bundle digest identifies the separately checked signed entry. No private run artifacts are included.

To reproduce the preview without overwriting the committed artifact:

```sh
node site/v6-verified-preview.mjs reports/v6/verified-preview.json /tmp/identitybench-v6-preview.html
cmp /tmp/identitybench-v6-preview.html site/v6-results.html
node --test site/tests/v6-verified-preview.test.mjs
```

Choose a fresh output path; the renderer refuses to overwrite files. Before adding a result, independently verify the complete run and signed bundle, review disclosure safety, and update the allowlisted aggregate. The renderer validates shape and bounds but does not authenticate the operator's evidence. Use `null` for unmeasured cost; the estimate shown covers the recorded base run and is not an invoice.
