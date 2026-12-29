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
npm ci          # exact versions from package-lock.json
npm run build   # writes ../assets/dist/lookout.js, lookout.css and rum-replay.js
```

Commit `assets/dist/` together with the source change. `cargo test -p
rainier-lookout` fails (`the_built_frontend_is_committed`) if the build is
missing or empty.

`npm run dev` rebuilds on every save; reload the dashboard to pick it up.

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

- `src/main.js` — router (history mode under the configured base)
- `src/App.vue` — header, collapsible sidebar, Live toggle, Clear
- `src/views/` — Dashboard (aggregate cards), Batches, BatchDetail
  (waterfall, entry content, related batches in the same trace), Entries
  (per type), Status, MCP, Models, Issue, Timing, Cases, CaseDetail, Search,
  Sessions, Session, NotFound
- `src/components/` — shared pieces
- `src/api.js` — the JSON API client; `DELETE` sends `X-Lookout: 1`
