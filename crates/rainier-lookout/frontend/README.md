# Lookout dashboard (frontend)

The Lookout dashboard is a Vue 3 + Tailwind CSS v4 app, built with Vite. The
build is committed to `../assets/dist/` (`lookout.js`, `lookout.css`,
`rum-replay.js` — stable names, no hashes). The crate compiles the dashboard
script and stylesheet in with `include_bytes!` (`src/http/shell.rs`) and the
session-replay recorder with `include_str!` (`src/rum.rs`). Building the Rust
crate never needs Node.

## Rebuilding

After changing anything under `src/`:

```sh
cd crates/rainier-lookout/frontend
PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci   # exact versions from package-lock.json
npm run build   # writes ../assets/dist/lookout.js, lookout.css and rum-replay.js
```

Commit `assets/dist/` together with the source change. `cargo test -p
rainier-lookout` fails (`the_built_frontend_is_committed`) if the build is
missing or empty.

`npm run dev` rebuilds on every save; reload the dashboard to pick it up.

## Seeing and testing it

`npm run storybook` shows every page and component in every state, with no
application behind it. The same stories are the tests: `npm run coverage` runs
them in your installed Chrome with the unit tests, and every line has to be used
by one. The commit hook (`git config core.hooksPath .githooks`) runs that,
`npm run lint` and `npm run check-dist` when anything here is staged.
[docs/features/storybook.md](docs/features/storybook.md) says how it works and
what fails a story.

## How it is served

`rainier_lookout::routes` serves a minimal HTML shell at the dashboard path
(`/_lookout` by default) and for every client-side route under it, plus
`/assets/lookout.js` and `/assets/lookout.css`. The session-replay recorder is
served at `{path}/rum-replay.js` while replay is on. The shell passes the base
path and API base to the app in a `<script type="application/json"
id="lookout-config">` element (`src/config.js` reads it).

The dashboard's Content-Security-Policy allows scripts, connections and fonts
only from this origin. Styles may be inline (`style-src 'self' 'unsafe-inline'`)
so a session replay can rebuild a recorded page's `style` attributes; scripts
stay same-origin:

- no `v-html` on API data;
- Vue's runtime-only build (templates are compiled by Vite), so no `eval`;
- no CDN, web font or external image.

## Layout

- `src/main.js` — mounts the app (history mode under the configured base)
- `src/router.js` — the pages, their titles, and focus on a new page's heading
- `src/load.js` — how a page asks the API: only the last answer counts
- `src/App.vue` — header, collapsible sidebar, Live toggle, Clear
- `src/views/` — Dashboard (aggregate cards), Batches, BatchDetail
  (waterfall, entry content, related batches in the same trace), Entries
  (per type), Status, MCP, Models, Issue, Timing, Cases, CaseDetail, Search,
  Sessions, Session, NotFound
- `src/components/` — shared pieces
- `src/**/*.stories.js`, `src/**/*.test.js`, `src/test/` — stories, tests and
  the invented answers they use; never in the build or the published crate
- `src/api.js` — the JSON API client; `DELETE` sends `X-Lookout: 1`
