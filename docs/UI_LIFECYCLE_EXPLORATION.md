# Historical UI lifecycle exploration

The 2026-09-30 exploration compared component-local state, a unified root, external state stores and separate controllers. Two isolated prototypes exercised state/lifetime alternatives without changing the mail core or production protocol. They are experiments, not current migration instructions.

The subsequent implementation uses a bounded mail workspace model, controller and page/window lifecycle guards while retaining three production React roots. [Current ownership](UI_WORKSPACE_STATE.md) describes the implemented contracts. Full alternatives, measured outcomes and historical migration proposals are archived under `docs/UI_LIFECYCLE_EXPLORATION.md` in the [Markdown archive](archive/README.md).
