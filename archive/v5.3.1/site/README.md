# Archived v5.3.1 leaderboard

The [static site](index.html) and [aggregate download](data/leaderboard.json) preserve the 96-scenario full leaderboard. The [core board](../../../reports/v53/leaderboard.md) covers 48 scenarios. See the [scoring addendum](../../../docs/v531-scoring-addendum.md) and [final homepage revision](https://github.com/rlwillen0121/identity-eval-harness/tree/2645d150bca498970488718cf1bd748d832bd3b5).

Verify from the repository root.

```sh
node archive/v5.3.1/site/build.mjs --check
node --test "archive/v5.3.1/site/tests/*.test.mjs"
```

Serve this directory locally to browse the archived page. It is outside the public deployment.
