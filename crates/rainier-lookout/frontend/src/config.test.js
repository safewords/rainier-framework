import { afterEach, expect, test, vi } from 'vitest'

async function read(text) {
  vi.resetModules()
  document.head.innerHTML = text === undefined ? '' : `<script type="application/json" id="lookout-config">${text}</script>`
  return (await import('./config.js')).config
}
afterEach(() => (document.head.innerHTML = ''))

const NOTHING = { base: '', api: '/api', environment: '', store: '', insights: { enabled: true, window: 60, min: 5, change: 50, forecast: 6 }, stream: true, mcp: null }

test('a page with no config, or one that is not JSON, still opens', async () => {
  expect(await read()).toEqual(NOTHING)
  expect(await read('{ not json')).toEqual(NOTHING)
})

test('what the server wrote', async () => {
  const mcp = { path: '/mcp', name: 'Shop', open: true, tokens: true, tools: ['a', 7], prompts: 'none' }
  const insights = { enabled: false, window_minutes: 30.9, min_count: 0, change_percent: 'lots', forecast_buckets: 3 }
  expect(await read(JSON.stringify({ base: '/_lookout', api: '/_lookout/api', environment: 'staging', store: 'database', insights, stream: false, mcp }))).toEqual({
    base: '/_lookout',
    api: '/_lookout/api',
    environment: 'staging',
    store: 'database',
    insights: { enabled: false, window: 30, min: 5, change: 50, forecast: 3 },
    stream: false,
    mcp: { path: '/mcp', name: 'Shop', open: true, tokens: true, tools: ['a'], prompts: [] },
  })
})

test('an MCP server with no path is none', async () => {
  expect((await read('{"mcp":{"name":"Shop"}}')).mcp).toBeNull()
  expect((await read('{"mcp":{"path":"/mcp"}}')).mcp).toEqual({ path: '/mcp', name: '', open: false, tokens: false, tools: [], prompts: [] })
})
