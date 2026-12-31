# Storybook and the commit gate

> **Status:** STABLE
> **Owners (code):** `.storybook/`, `vitest.config.js`, `src/**/*.stories.js`, `src/**/*.test.js`, `src/Guide.mdx`, `src/test/`, the frontend block of `/.githooks/pre-commit`
> **Related docs:** [the frontend's README](../../README.md), [Lookout](../../../../../docs/lookout.md)
> **Last verified against code:** 2026-12-30

## Overview

Every page and component of the dashboard, in every state it can be in, without
an application behind it. The stories are also the tests: each runs in Chrome,
and the commit hook refuses a commit when one fails, when something is not
accessible, or when a line of code is used by no test and no story.

It is for people who change the dashboard. None of it is in the published crate
or in `assets/dist`.

```mermaid
flowchart LR
  stories["*.stories.js"] --> storybook["npm run storybook"]
  stories --> chrome["vitest: stories, in Chrome"]
  unit["*.test.js"] --> node["vitest: unit, in Node"]
  chrome --> cover["one coverage figure: 100 %"]
  node --> cover
  cover --> hook["pre-commit"]
  src["src/"] --> dist["assets/dist, compiled into the crate"]
  dist --> hook
```

## How it works today

### Interfaces

| Command | What it does |
|---|---|
| `npm run storybook` | Storybook at http://localhost:6006. Start with **Guide** |
| `npm test` | the unit tests only. Needs no browser |
| `npm run test:stories` | every story, in Chrome |
| `npm run coverage` | both, and the coverage figure |
| `npm run build-storybook` | Storybook as static files, in `storybook-static/` |
| `npm run check-dist` | whether the staged `assets/dist` is what `src/` builds to |

The stories run in the installed Google Chrome. Do not run `playwright install`,
and set `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1` for `npm ci`. On a machine where
Chrome is somewhere unusual, name a channel in `STORYBOOK_BROWSER`.

### Where things are

- `.storybook/kit/` is a shared set of helpers, replaced whole when it changes.
  Do not edit it here. Its README says what each file does.
- `.storybook/preview.js` gives a story its router, its live stream and its
  answers, and checks it afterwards. The Guide lists what a story can set.
- `src/test/fixtures/` is what the JSON API answers, field for field. The shapes
  are the crate's: `src/entry.rs`, `src/cases.rs`, `src/http/`.
- `src/test/outage.js` makes a request fail until the story mends it.
- `src/load.js` is how every page asks the API. `useLoad` uses only the answer
  to the last question, and `usePages` reads a list backwards a page at a time.

### What fails a story

- its own `play` function
- an accessibility finding, in the light or the dark theme (WCAG 2.2 AA and best
  practices)
- scrolling sideways at 320 px
- a request nothing answers, a picture that does not load, anything from another
  host
- a warning from Vue about a component used wrongly

### The gate

`.githooks/pre-commit` runs lint, the unit tests, every story, coverage at 100 %
and `check-dist` when anything in this directory is staged. When Storybook's
setup or a library changed, it builds Storybook too. It runs before the Rust
checks and whether or not any Rust is staged. A commit that only changes
documentation skips it.

**No workflow runs any of this**, so a commit made with `--no-verify` is checked
by nobody.

`src/stories.test.js` fails when a component has no stories file.
`scripts/notices.test.js` fails when a library is added to `dependencies`: it
ships inside the crate, so its licence needs a notice in `scripts/notices.mjs`.

### Edge cases & gotchas

- The test setup is in `vitest.config.js` and not in `vite.config.js`, so the
  dashboard builds without Storybook or Vitest installed.
- Versions are exact, dev dependencies included. TypeScript is only here for
  Storybook's reading of props, which does not work with version 7 yet, so it
  stays on 6.
- `requests` is filled a moment after a click. Wait for it:
  `await waitFor(() => expect(requests).toHaveLength(1))`.
- Escape and Tab inside a `<dialog>` need real keys: `realUser()` from the kit.
- A story about Live sends the news itself:
  `sockets.at(-1).receive({ id: 'new' }, 'batch')`. Waiting for the next poll
  takes longer than a story may.
- A test that passes alone and times out in the full run met a busy machine. Run
  the file again before changing anything. `VITEST_MAX_WORKERS=4` opens fewer
  tabs at once, for `npm run coverage` and for the hook.

## History & references

Added 2026-12-30, with every library at its latest version. The dashboard had no
tests of its own before.

## Proposed / Ideas (backlog)

| Idea | Motivation | Sketch | Status |
|---|---|---|---|
| Run the gate in a workflow | a contributor may not have the hook on | a job with Chrome that runs `npm ci`, `npm run coverage` and `npm run check-dist` | Idea |
