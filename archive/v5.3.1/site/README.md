# Archived v5.3.1 leaderboard

The [static site](index.html) and [aggregate download](data/leaderboard.json) preserve the 96-scenario full leaderboard. The [core board](../source/reports/v53/leaderboard.md) covers 48 scenarios. See the [scoring addendum](../source/docs/v531-scoring-addendum.md) and [frozen source snapshot](https://github.com/rlwillen0121/identity-eval-harness/tree/579bcf071bfbf3bdca57d3aea6cf3f92f1475124).

Verify from the repository root.

```sh
node archive/v5.3.1/site/build.mjs --check
node --test "archive/v5.3.1/site/tests/*.test.mjs"
```

Serve this directory locally to browse the archived page. It is outside the public deployment.
