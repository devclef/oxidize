---
name: Agent task
about: One spec task for one role agent
title: "[role] Short imperative summary"
labels: ["status:ready"]
# Also add exactly one agent:<role> label, or the dispatcher will not claim it.
---

**Spec:** [.kiro/specs/NN-name/tasks.md](../blob/main/.kiro/specs/NN-name/tasks.md) · Task N · Requirements: R?.?
**Agent:** backend-dev | frontend-dev
**Depends on:** none

## Context

Two or three sentences on why this task exists.

## Scope

Paths this task may change:

- `path/one`
- `path/two`

## Out of scope

- Anything not listed above.

## Acceptance criteria

- [ ] Testable criterion
- [ ] Testable criterion

## Validation

```bash
bash scripts/check.sh
```
