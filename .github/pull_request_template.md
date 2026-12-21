## Change and acceptance criteria

<!-- What should a user be able to do? What observable result counts as success? -->

## Real end-to-end verification

<!-- Keep this PR in Draft until the real workflow passes and all required evidence is attached. -->

- Baseline and tested revision
- Target environment, app versions, input mode and backend
- Steps to reproduce and verify the running build
- Expected result and actual result before and after

## Evidence

<!-- Attach or link evidence here, even for a Draft. Redact private data. -->

- Before and after screenshots, recording or sanitized output
- Regression tests, commands and results, including failures and skips
- Benchmark comparison for engine, ranking, learning or performance changes
  (same dataset and settings, sample counts, units and regressions)

## Stability and remaining risks

<!-- Attach the run log. Explain any inapplicable checks. For a Draft, list missing evidence and next steps. -->

- Attempt definition, scenario counts, failures and retries
- Final streak for intermittent bugs or changes involving timing, concurrency or repeated input
  (at least 30 consecutive real end-to-end passes, zero failures, restart after a fix)
- Untested cases, known limitations and remaining verification

## Ready for review

- [ ] I verified the affected workflow end to end in the actual target environment.
- [ ] I attached evidence for the tested revision and documented any gaps.
- [ ] I met the applicable stability and benchmark requirements in `CONTRIBUTING.md`.
