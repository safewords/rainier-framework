// Units of work as `GET /api/batches/{id}` answers them (`entry::Batch`), and
// as the list does (`entry::BatchSummary`).
import { before, later } from './time.js'
import { RECORDING } from './recording.js'

export const VIEW = '0123456789abcdef0123456789abcdef'
export const SESSION = '5e5510a1b2c3d4e5f60718293a4b5c6d'

let ids = 0
/** One entry, `ms` into its batch. */
export function entry(type, summary, ms, durationMs, extra = {}) {
  ids += 1
  return {
    id: `e${ids}`,
    type,
    span_id: `span${ids}`,
    parent_span_id: null,
    family_hash: null,
    summary,
    ms,
    duration_us: durationMs === null ? null : Math.round(durationMs * 1000),
    tags: [],
    content: {},
    ...extra,
  }
}

/** A whole batch around `entries`. */
export function batch(fields, entries = []) {
  const started_at = fields.started_at ?? before(90)
  const id = fields.id
  return {
    trace_id: `trace-${id}`,
    kind: 'request',
    route_name: null,
    route_pattern: null,
    method: null,
    status: null,
    guard: null,
    user_id: null,
    duration_us: 0,
    has_exception: false,
    has_slow: false,
    host: 'web-1',
    tags: [],
    ...fields,
    started_at,
    entries: entries.map(({ ms, ...e }) => ({ ...e, batch_id: id, occurred_at: later(started_at, ms) })),
  }
}

/** The same batch as a list shows it. */
export function summary({ entries, route_pattern: _pattern, ...rest }) {
  const counts = {}
  for (const e of entries) counts[e.type] = (counts[e.type] || 0) + 1
  return { ...rest, counts }
}

export const FRAMES = [
  { function: 'shop::orders::load', file: './src/orders.rs', line: 42 },
  { function: 'shop::http::orders::store', file: './src/http/orders.rs', line: 18 },
  { function: 'shop::http::show' },
]
export const BACKTRACE = [
  '   0: std::panicking::begin_panic',
  '   1: shop::orders::load',
  '             at ./src/orders.rs:42:17',
  '   2: tokio::runtime::task::poll',
  '   3: shop::http::orders::store',
  '             at ./src/http/orders.rs:18:9',
  '',
  'note: some details are omitted',
].join('\n')
export const FINGERPRINT = 'HttpRequest|Internal|order N is missing|shop::orders::load'

export function exceptionEntry(ms = 40, extra = {}) {
  return entry('exception', 'Internal: order 4897 is missing', ms, null, {
    family_hash: FINGERPRINT,
    content: {
      type: 'HttpRequest',
      kind_label: 'Internal',
      exception: {
        message: 'order 4897 is missing',
        sources: ['database error', 'connection closed before the answer'],
        backtrace: BACKTRACE,
        details: { order: 4897 },
      },
      frames: FRAMES,
    },
    ...extra,
  })
}

const SQL = 'SELECT * FROM posts WHERE user_id = ? ORDER BY created_at DESC LIMIT 20'
const N1 = 'SELECT * FROM comments WHERE post_id = ?'

/** A slow request: nested spans, an N+1, and what was captured of it. */
export function slowRequest() {
  const root = entry('request', 'GET /posts 200', 0, 1240, {
    family_hash: 'posts.index',
    content: {
      user: { id: '42', name: 'Ada Moss', email: 'ada@example.com', avatar_url: 'https://app.example.com/avatars/42.png', extra: { plan: 'team', limits: { seats: 5 }, trial_ends: null } },
      client: {
        ip: '203.0.113.0/24',
        browser: { name: 'Chrome', version: '143' },
        os: { name: 'macOS', version: '15.1.0' },
        device: 'desktop',
        user_agent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36',
        origin: 'https://app.example.com',
        referer: 'https://app.example.com/posts',
        language: 'en-GB',
      },
      'request.headers': { accept: 'application/json', authorization: '[redacted]' },
      'request.body': { page: 2 },
      'response.body': { data: [{ id: 1, title: 'Hello' }] },
    },
  })
  const under = (e) => ({ ...e, parent_span_id: root.span_id })
  const query = entry('query', SQL, 20, 640, {
    family_hash: SQL,
    tags: ['slow'],
    content: { 'db.query.text': SQL, 'code.trace': FRAMES.slice(0, 2) },
  })
  const comments = Array.from({ length: 12 }, (_, i) => under(entry('query', N1, 700 + i * 12, 9, { family_hash: N1, tags: ['n_plus_one'] })))
  return batch(
    {
      id: '0193a001-slow-request',
      summary: 'GET /posts 200',
      route_name: 'posts.index',
      route_pattern: '/posts',
      method: 'GET',
      status: 200,
      guard: 'web',
      user_id: '42',
      duration_us: 1_240_000,
      has_slow: true,
      tags: ['tenant:acme', 'n_plus_one'],
    },
    [
      root,
      under(query),
      entry('slow', `slow query: ${SQL} (640 ms, threshold 100 ms)`, 20, 640, {
        family_hash: `query:${SQL}`,
        content: { entry_id: query.id, entry_type: 'query', family: SQL, duration_ms: 640, threshold_ms: 100 },
      }),
      ...comments,
      entry('n_plus_one', `12× ${N1}`, 700, 108, { family_hash: N1, tags: ['n_plus_one'], content: { sql: N1, count: 12, total_ms: 108, entry_ids: comments.map((c) => c.id) } }),
      under(entry('cache', 'cache get posts:1 hit', 670, 1.2, { family_hash: 'get (default)', tags: ['hit'], content: { 'cache.operation': 'get', 'cache.store': 'default', 'cache.key': 'posts:1' } })),
      under(entry('http_client', 'GET https://api.example.com/rates', 860, 310, { content: { 'http.request.method': 'GET', 'url.full': 'https://api.example.com/rates', 'http.response.status_code': 200 } })),
      entry('job', 'dispatched SendDigest to mail', 1180, 2, { family_hash: 'dispatch:SendDigest', content: { 'rainier.job.name': 'SendDigest', 'messaging.destination.name': 'mail' } }),
      entry('log', 'digest queued', 1185, null, { content: { level: 'info', message: 'digest queued' } }),
    ],
  )
}

/** A request that failed, by a visitor who was not signed in. */
export function failedRequest() {
  return batch(
    {
      id: '0193a002-failed-request',
      summary: 'POST /orders 500',
      route_name: 'orders.store',
      route_pattern: '/orders',
      method: 'POST',
      status: 500,
      duration_us: 61_000,
      has_exception: true,
      started_at: before(420),
    },
    [entry('request', 'POST /orders 500', 0, 61, { family_hash: 'orders.store', tags: ['failed'] }), exceptionEntry()],
  )
}

export function job() {
  return batch(
    { id: '0193a003-job', kind: 'job', trace_id: 'trace-0193a001-slow-request', summary: 'SendDigest', route_name: null, duration_us: 2_400_000, tags: ['queue:mail'], started_at: before(80) },
    [entry('job', 'SendDigest', 0, 2400, { family_hash: 'SendDigest', content: { 'rainier.job.name': 'SendDigest', 'rainier.job.outcome': 'processed' } })],
  )
}

export function command() {
  return batch({ id: '0193a004-command', kind: 'command', summary: 'cache:clear', duration_us: 38_000, started_at: before(3700), host: null }, [])
}

const DEVICE = {
  browser: { name: 'Safari', version: '18.1' },
  os: { name: 'iOS', version: '18.1' },
  kind: 'mobile',
  screen: '390x844',
  dpr: 3,
  viewport: '390x664',
  memory: 8,
  cores: 6,
  touch: 5,
  connection: { type: '4g', rtt: 50, downlink: 9.5, save_data: true },
  ip: '203.0.113.0/24',
  language: 'en-GB',
  timezone: 'Europe/London',
}

/** An API call as the browser saw it, on the slow request's trace. */
export function browserCall() {
  return batch(
    {
      id: '0193a005-browser-call',
      kind: 'browser',
      trace_id: 'trace-0193a001-slow-request',
      summary: 'api /posts 200',
      route_name: 'posts.index',
      status: 200,
      duration_us: 1_412_400,
      host: 'https://app.example.com/feed',
      tags: ['browser', `pageview:${VIEW}`, `session:${SESSION}`],
      started_at: before(91),
    },
    [
      entry('custom', 'api /posts 200', 0, 1412.4, {
        content: {
          url: 'https://api.example.com/posts',
          timing: { duration: 1412.4, queued: 4, dns: 12, connect: 31.2, tls: 24, waiting: 1290, download: 51.2, server: 1240, protocol: 'h2', transfer: 18_300, decoded: 1_640_000, initiator: 'fetch', status: 200 },
          page: { url: 'https://app.example.com/feed', referrer: 'https://www.example.com/', age: 42_000, vitals: { lcp: 1200.5, fcp: 610, cls: 0.02, inp: 90 }, load: { ttfb: 120 } },
          device: DEVICE,
        },
      }),
    ],
  )
}

/** A page view: its load, the routes it moved through, and an error. */
export function pageView() {
  return batch(
    {
      id: '0193a006-page-view',
      kind: 'page',
      trace_id: VIEW,
      summary: 'page /feed — loaded in 1.2 s, 2 route changes, 1 error',
      duration_us: 1_240_000,
      has_exception: true,
      user_id: '42',
      host: 'https://app.example.com/feed',
      tags: ['browser', 'page', `pageview:${VIEW}`, `session:${SESSION}`, 'profile:ada'],
      started_at: before(140),
    },
    [
      entry('custom', 'page /feed', 0, 1240, {
        content: {
          url: 'https://app.example.com/feed',
          page: { url: 'https://app.example.com/feed', age: 42_000 },
          device: DEVICE,
          activity: {
            load: { ttfb: 120, dom_ready: 640, load: 1240, dns: 12, connect: 31, protocol: 'h2', type: 'navigate' },
            navigations: [{ to: '/feed', at: 900 }, { to: '/chats', at: 30_000 }],
            errors: [{ message: 'TypeError: x is undefined', source: 'https://app.example.com/assets/app.js', line: 3, col: 14, page: '/feed', at: 12_000 }],
            long_tasks: { count: 2, total: 380, longest: 260 },
            vitals: { lcp: 1200.5, fcp: 610, cls: 0.02, inp: 90 },
          },
        },
      }),
    ],
  )
}

/** A session replay, recorded because a request on its trace failed. */
export function replay(trigger = 'failed', extra = {}) {
  return batch(
    {
      id: '0193a007-replay',
      kind: 'browser',
      trace_id: 'trace-0193a002-failed-request',
      summary: `replay /feed (${trigger})`,
      duration_us: 14_000_000,
      host: 'https://app.example.com/feed',
      tags: ['browser', 'replay', `pageview:${VIEW}`, `session:${SESSION}`],
      started_at: before(150),
      ...extra,
    },
    [entry('custom', `replay /feed (${trigger})`, 0, 14_000, { content: { kind: 'replay', trigger, page: { url: 'https://app.example.com/feed' }, device: DEVICE, replay: RECORDING, bytes: RECORDING.length } })],
  )
}

/** Everything above, by id. */
export const all = () => [slowRequest(), failedRequest(), job(), command(), browserCall(), pageView(), replay()]
