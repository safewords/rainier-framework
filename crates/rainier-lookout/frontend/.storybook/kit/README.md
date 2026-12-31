# Storybook kit

A shared set of helpers for Storybook, copied into this folder. Do not edit the
copy: it is replaced whole when the kit changes.

| File | What it does |
|---|---|
| `mockApi.js` | answers `fetch` from a story's `parameters.api`; a request nothing answers fails the story |
| `mockSocket.js` | `WebSocket` and `EventSource` that connect at once and say what the story tells them to |
| `checks.js` | fails a story for a misuse warning from Vue, a broken picture, another host, dark-theme contrast, or sideways scrolling at 320 px |
| `user.js` | real keys and clicks, for native dialogs and popovers |
| `vitest.js` | `testConfig()`: unit tests and stories in one Vitest run with one coverage figure, which must be 100 % |
| `missingStories.js` | the components that have no stories file |
| `pre-commit.sh` | the gate: lint, tests, stories, accessibility, 100 % coverage, build |
