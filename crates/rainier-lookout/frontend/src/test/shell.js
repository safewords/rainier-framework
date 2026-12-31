// What the server writes into the page around the dashboard (`src/http/shell.rs`).
// Import it before anything of the app's: `config.js` reads it once, as it loads.
export const SHELL = {
  base: '/_lookout',
  api: '/_lookout/api',
  environment: 'staging',
  store: 'database',
  insights: { enabled: true, window_minutes: 60, min_count: 5, change_percent: 50, forecast_buckets: 6 },
  stream: true,
  mcp: null,
}

const element = document.createElement('script')
element.type = 'application/json'
element.id = 'lookout-config'
element.textContent = JSON.stringify(SHELL)
document.head.append(element)
