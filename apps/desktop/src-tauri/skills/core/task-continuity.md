---
name: task-continuity
description: Continue prior work from verified task memory without confusing it with a new instruction.
triggers:
  - continue previous task
  - save what you wrote
  - continue the essay
---

# Task continuity

1. Determine whether the user says continue, asks about prior work, or starts a fresh task. Current wording and explicit task boundaries take priority over memory.
2. Retrieve the smallest relevant prior task state: objective, completed steps, evidence, open steps, and current environment.
3. Treat old plans and tool outputs as historical facts, not permission to repeat external actions or overwrite files.
4. Recheck volatile state (running app, model, window, connector, file digest) before acting.
5. Continue from the first unfinished authorized step and report changes since the last verified checkpoint.
