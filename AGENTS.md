# Working on Zeta

Read [CONTRIBUTING.md](CONTRIBUTING.md) before planning verification. It defines
the acceptance criteria, stability threshold and evidence required for review.
Use the [pull request template](.github/pull_request_template.md) for every PR,
including PRs created through a CLI or API.

## Before claiming a fix

1. State the observable outcome and how you will check it. For a bug, reproduce
   the failure on the original version and capture evidence before editing.
2. Run the relevant automated checks. Exercise the changed build end to end in
   the actual target environment. Verify which binary or service is running.
3. Check the outcome the user cares about. For dictionary changes, follow the
   selection through insertion, storage, restart and reuse. A successful build,
   a healthy service or a single successful selection proves only that step.
4. For intermittent or timing-sensitive behavior, apply the
   [stability rule](CONTRIBUTING.md#stability). Report failed attempts as well
   as the final run. If the user reports another failure, reopen the diagnosis.

## Reporting and publishing

- State what changed, what you actually tested, the observed results and what
  remains unverified. Distinguish isolated tests from real application runs.
  Never invent results, mark unrun checks as passed or claim completion while
  acceptance criteria remain unmet.
- Attach or link reviewable evidence in every PR. Keep the PR **Draft** if
  real end-to-end verification or any required evidence is missing. Say what
  is blocked and how to verify it. Recheck affected results after changes.
- Write Git commit subjects and bodies, PR titles and descriptions, and review
  comments in English. Omit AI attribution and generated-by trailers.
- Keep local plans, design notes, diagnostic output and private test data out
  of commits. Only commit development documents when explicitly requested.
