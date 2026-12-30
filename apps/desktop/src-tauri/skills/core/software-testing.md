---
name: software-testing
description: Select and run relevant tests, inspect failures, and report exact coverage and limits.
triggers:
  - run the tests
  - test this app
  - verify this fix
  - run acceptance tests
---

# Software testing

1. Identify the behavior under test, expected result, risk boundaries, and existing test commands/fixtures.
2. Prefer focused deterministic tests first, then relevant integration/build checks. Do not test against real accounts or perform external writes without authorization.
3. Inspect failures rather than retrying blindly. Record the exact command, exit code, and test counts.
4. Include negative cases, unavailable tools, timeout/cancellation, and verification/readback where relevant.
5. Report passed, failed, skipped, and untested paths separately. A passing unit test is not an end-to-end acceptance result.
