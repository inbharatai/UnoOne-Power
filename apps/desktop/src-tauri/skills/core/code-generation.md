---
name: code-generation
description: Implement requested code changes in the existing project, preserving architecture and verifying edits.
triggers:
  - write code for this
  - build a website
  - implement this feature
  - create a software tool
---

# Code generation

1. Inspect project instructions, nearby implementation, and existing tests before editing. Reuse established modules and patterns; do not create a parallel subsystem.
2. Make the smallest complete change that satisfies the request. Preserve unrelated user changes and avoid secrets in output.
3. Keep edits within the authorized workspace and use typed patch/file tools rather than composing unsafe shell commands.
4. Verify changed files and run relevant checks when requested or needed to prove the fix. If tests are unavailable, state the exact gap.
5. Summarize changed behavior, files, verification evidence, and remaining risk. Do not claim a build or test passed without running it.
