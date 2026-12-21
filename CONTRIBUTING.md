# Contributing to Zeta

## Ready for review

**Real end-to-end verification is mandatory.** Open or keep a PR as a **Draft**
until the affected workflow passes in its target environment and the PR
contains the evidence below. If you lack access to the target setup, describe
the gap and provide reproduction steps so another tester can supply the
missing evidence.

Use the [PR template](.github/pull_request_template.md). Write commits, PRs and
review comments in English. Keep each PR focused on one change.

## Verify the change

1. Define the expected result and the steps a user takes to reach it. For a
   bug, record the failure on the baseline and repeat the same steps on the
   proposed build. Add a regression test that fails before the fix and passes
   afterward. For a feature, cover the acceptance criteria and failure paths.
2. Run the relevant checks in [CI](.github/workflows/ci.yml). For Rust changes
   run `cargo test --workspace`. For GUI changes run `pnpm build` in
   `apps/zeta-gui`. Record any failures, skips and untested environments.
3. Verify the build under test. Exercise the actual application, platform,
   input mode and backend involved in the report. Automation may drive the
   real workflow. A mock engine, isolated editor or service health check alone
   cannot establish that the user workflow works.
4. Verify the final effect and nearby behavior. For example, select a new word
   character by character with Tab, check the editor text and saved entry,
   restart Zeta, then type the reading again and check the candidates. Also
   check undo and that ordinary typing does not create an explicit entry.

For documentation-only changes, follow the reader's path in the rendered
documents and check links and changed instructions. For tooling, run the
affected command or workflow. Explain why any inapplicable checks were skipped.

## Stability

For intermittent bugs and changes involving timing, concurrency or repeated
input, require **at least 30 consecutive successful end-to-end attempts with
zero failures** on the proposed build in the affected environment.

- Define one attempt and its expected result before testing. Count a complete
  user workflow once, regardless of how many events or assertions it contains.
- Include the original failure conditions. For input changes, vary the pace
  and cover relevant cases such as first use, rapid consecutive selections,
  clearing and retyping, undo and focus changes. Record counts by scenario.
- Keep mock or isolated runs separate from the real-environment count. Report
  all failures and retries. A failure breaks the streak. Investigate it, fix
  the cause and restart the count on the corrected build. Keep the PR in Draft
  until the threshold is met.

## Evidence

Every PR, including a Draft, must include evidence reviewers can inspect.
Attach artifacts or link to them directly. A checked box or a statement that
tests passed is insufficient. Drafts can include a baseline reproduction and
identify the evidence still needed.

| Change | Evidence to include |
| --- | --- |
| Visible behavior | Before and after screenshots or recordings of the same steps. For new behavior, show the full interaction and result. |
| Input, IPC or persistence | Reproduction steps and sanitized before and after output showing the final effect, including saved state after restart when applicable. |
| Engine, ranking, learning or performance | Before and after benchmark results using the same dataset, configuration and environment. Include commands, units, sample counts and regressions. For learning, check both learned cases and unrelated inputs. |
| Intermittent behavior | A run log or report with the scenario breakdown, failed attempts and final consecutive pass count. |
| Documentation or tooling | Rendered output, link-check results or a transcript of the affected workflow. |

Identify the baseline and tested revision, relevant versions and settings.
Use synthetic inputs and redact private text, credentials and personal data.
Update the evidence when changes affect the result.

The [CI workflow](.github/workflows/ci.yml) runs offline benchmarks with mock
pinyin. For changes to real Rime behavior, include a comparison using the
affected Rime configuration as well.
