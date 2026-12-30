---
name: debugging
description: Reproduce failures, trace the responsible path, apply focused fixes, and verify the result.
triggers:
  - debug this error
  - trace this crash
  - fix this bug
  - fix failing build
  - resolve this failure
---

# Debugging

1. Capture the exact error, environment, model/provider state, and steps that reproduce it. Distinguish startup, provider, harness, tool, and UI failures.
2. Trace from the failing boundary to the responsible code and identify the earliest incorrect state transition.
3. Preserve logs and user data. Change one root cause at a time; avoid broad rewrites and speculative fallbacks.
4. Reproduce the original failure, apply the narrow fix, and run the relevant regression checks. Recheck adjacent paths that share the changed code.
5. Report what was and was not reproduced. Never label a failure fixed based only on a successful build.
