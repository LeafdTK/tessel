---
name: Waiting and failing
when: Something is loading, slow, or went wrong.
parts: [progress, reason, way out]
---

## Holds
- Under a fifth of a second nothing shows. After that there is a sign in the place the result will appear.
- The page keeps its shape while it loads, so nothing jumps.
- A failure says what happened and what to do, in plain words, next to what failed.
- What was already there stays on screen while newer data loads.

## Free
- A skeleton, a spinner or a thin bar.
- Trying again by itself, if it says so.

## Never
- A raw error or a code on its own.
- A spinner with no end.
- Pretending it worked.
