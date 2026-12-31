const on = (slow_ms = null, sample_rate = 1) => ({ enabled: true, sample_rate, slow_ms })
export const status = () => ({
  enabled: true,
  store: 'database',
  store_kind: 'database',
  environment: 'staging',
  sample_rates: { request: 0.1, job: 1, command: 1 },
  watchers: {
    request: on(1000),
    query: on(100),
    cache: on(null, 0.25),
    http_client: on(1000),
    job: on(30_000),
    mail: on(),
    exception: on(),
    log: on(),
    view: { enabled: false, sample_rate: 1, slow_ms: null },
  },
  retention: { batches_hours: 48, aggregates_days: 30 },
  n_plus_one: { enabled: true, min_repeats: 5, min_total_ms: 10 },
  insights: { enabled: true, window_minutes: 60, min_count: 5, change_percent: 50, forecast_buckets: 6 },
  log_level: 'info',
  longmire: { linked: false, reach: 'local' },
})

/** The application's MCP server, as the shell describes it (`shell::McpLink`). */
export const MCP = {
  path: '/mcp',
  name: 'Example Shop',
  open: false,
  tokens: true,
  tools: ['lookout_health', 'lookout_requests', 'lookout_batch', 'orders_find'],
  prompts: ['lookout_triage'],
}
