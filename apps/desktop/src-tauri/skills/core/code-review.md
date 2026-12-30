---
name: code-review
description: Review code for correctness, security, regressions, and missing tests with evidence-based findings.
triggers:
  - review this code
  - find code bugs
  - inspect this change
  - review pull request
---

# Code review

1. Establish the requested scope and read the current implementation plus its callers and tests.
2. Trace concrete failure paths, input validation, permissions, error handling, concurrency, and state changes.
3. Report only actionable findings, ordered by severity, with file/line evidence and a reproducible consequence.
4. Separate confirmed defects from hypotheses and note relevant coverage gaps.
5. Do not modify files during a review-only request. If asked to fix findings, implement focused changes and verify them separately.
