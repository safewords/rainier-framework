// The measurements: aggregates, series, insights and models, as
// `src/http/api.rs` shapes them.
import { familyId, histogramPercentile, mergeHistograms } from '../../format.js'
import { before } from './time.js'

/** A histogram whose middle is about `ms`, `count` times over. */
export function histogram(count, ms) {
  const middle = Math.round(Math.log2(ms * 1000) * 4) + 1
  const shape = { [middle - 2]: 0.2, [middle]: 0.5, [middle + 3]: 0.2, [middle + 8]: 0.1 }
  return Object.fromEntries(Object.entries(shape).map(([slot, part]) => [slot, Math.max(1, Math.round(count * part))]))
}
const percentiles = (h, max) => Object.fromEntries([50, 90, 95, 99].map((p) => [`p${p}_us`, histogramPercentile(h, p, max)]))

function aggregate(type, key, count, ms, maxMs) {
  const h = histogram(count, ms)
  return {
    bucket_start: before(600),
    period_s: 600,
    entry_type: type,
    key,
    count,
    sum_us: Math.round(count * ms * 1000),
    max_us: Math.round(maxMs * 1000),
    histogram: h,
    average_us: Math.round(ms * 1000),
    family_id: familyId(type, key),
    ...percentiles(h, maxMs * 1000),
  }
}

const FAMILIES = {
  request: [['posts.index', 4820, 189, 2400], ['orders.store', 310, 61, 900], ['health', 14_000, 0.8, 12]],
  query: [['SELECT * FROM posts WHERE user_id = ? ORDER BY created_at DESC LIMIT 20', 4900, 42, 1900], ['SELECT * FROM comments WHERE post_id = ?', 58_000, 0.9, 61]],
  exception: [['HttpRequest|Internal|order N is missing|shop::orders::load', 14, 0, 0], ['Job|Timeout|the mail server did not answer', 3, 0, 0]],
  job: [['SendDigest', 240, 2400, 9100], ['ResizeImage', 80, 640, 2000], ['dispatch:SendDigest', 240, 2, 14]],
  http_client: [['GET https://api.example.com/rates', 900, 310, 5200]],
}
export const aggregates = (type) => (FAMILIES[type] || []).map((row) => aggregate(type, ...row))

const SCALE = { request: [320, 189], exception: [2, 0], job: [16, 2400], query: [500, 42] }

/** Zero-filled points from `since` to `until` (or now), and a forecast past them. */
export function series(type, query = {}) {
  const period = Number(query.period || 600)
  const [scale, ms] = SCALE[type] || [6, 12]
  const from = Math.floor(Date.parse(query.since || before(86_400)) / 1000 / period) * period
  const to = Math.floor(Math.min(Date.now(), Date.parse(query.until || before(0))) / 1000 / period) * period
  const data = []
  for (let at = from; at <= to; at += period) {
    const count = Math.max(0, Math.round(scale * (1 + 0.6 * Math.sin(at / 9000))))
    const average_us = count ? Math.round(ms * 1000 * (1 + 0.3 * Math.sin(at / 5000))) : 0
    const h = count && ms ? histogram(count, ms) : {}
    const max_us = Math.round(average_us * 6)
    data.push({ bucket_start: new Date(at * 1000).toISOString(), count, sum_us: count * average_us, max_us, average_us, ...percentiles(h, max_us) })
  }
  const ahead = query.forecast === undefined ? 6 : Number(query.forecast)
  const forecast = Array.from({ length: ahead }, (_, i) => ({ bucket_start: new Date((to + (i + 1) * period) * 1000).toISOString(), count: scale * 1.04, average_us: ms * 1010.5 }))
  const whole = mergeHistograms(data.map((p) => (p.count && ms ? histogram(p.count, ms) : null)))
  const worst = Math.max(0, ...data.map((p) => p.max_us))
  const keys = Object.fromEntries((FAMILIES[type] || []).slice(0, Number(query.keys || 0)).map(([key]) => [key, data]))
  return { data, forecast, period, percentiles: percentiles(whole, worst), histogram: whole, keys }
}

export const insights = () => ({
  data: [
    { kind: 'new', severity: 'bad', type: 'exception', key: 'HttpRequest|Internal|order N is missing|shop::orders::load', current: 14, previous: 0, change_percent: null },
    { kind: 'slower', severity: 'bad', type: 'query', key: 'SELECT * FROM posts WHERE user_id = ? ORDER BY created_at DESC LIMIT 20', current: 42_000, previous: 18_000, change_percent: 133.3 },
    { kind: 'rising', severity: 'notice', type: 'request', key: null, current: 4820, previous: 2100, change_percent: 129.5 },
    { kind: 'faster', severity: 'good', type: 'job', key: 'ResizeImage', current: 640_000, previous: 1_400_000, change_percent: -54.3 },
    { kind: 'falling', severity: 'notice', type: 'cache', key: 'get', current: 900, previous: 2400, change_percent: -62.5 },
    { kind: 'projected', severity: 'notice', type: 'request', key: 'posts.index', current: 6100, previous: 4820, change_percent: 26.6 },
    { kind: 'projected', severity: 'notice', type: 'job', key: null, current: 100, previous: 240, change_percent: -58.3 },
  ],
  config: { enabled: true, window_minutes: 60, min_count: 5, change_percent: 50, forecast_buckets: 6 },
  enabled: true,
})

export const models = () => ({
  data: [
    { model: 'Post', total: 1310, actions: { created: 240, updated: 1040, deleted: 30 }, last_bucket: before(300) },
    { model: 'Comment', total: 420, actions: { created: 400, upserted: 20 }, last_bucket: before(4000) },
  ],
  since: before(86_400),
  period_s: 600,
})

export const modelChanges = () => ({
  data: [
    change('m1', 'created', ['4897'], { kind: 'request', summary: 'POST /posts 201', trace_id: 'trace-0193a001-slow-request' }),
    change('m2', 'updated', ['1', '2', '3'], { kind: 'job', summary: 'SendDigest', trace_id: 'trace-0193a001-slow-request' }),
    change('m3', 'deleted', null, { kind: 'command', summary: 'posts:prune', trace_id: null }),
  ],
  next: null,
})
function change(id, action, keys, batch) {
  return {
    id,
    batch_id: '0193a001-slow-request',
    type: 'model',
    span_id: null,
    parent_span_id: null,
    family_hash: `Post:${action}`,
    summary: `Post ${action}`,
    occurred_at: before(200),
    duration_us: null,
    tags: [],
    content: { action, model: 'Post', model_type: 'shop::models::Post', table: 'posts', keys, batch },
  }
}

export const familyOf = (type, id) => (FAMILIES[type] || []).map(([key]) => key).find((key) => familyId(type, key) === id) ?? null
