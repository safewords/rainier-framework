const two = (n) => String(n).padStart(2, '0')

/** Three figures or so: `1.24`, `12.4`, `124`. */
const figures = (n) => (n < 9.995 ? n.toFixed(2) : n < 99.95 ? n.toFixed(1) : String(Math.round(n)))

/**
 * Microseconds as numbers with their units, each unit taken over by the next
 * where rounding would reach it: `1.00 s`, never `1000 ms`.
 */
function measure(us) {
  if (us < 9.95) return [[Math.round(us * 10) / 10, 'µs']]
  if (us < 999.5) return [[Math.round(us), 'µs']]
  if (us < 999_500) return [[figures(us / 1000), 'ms']]
  if (us < 59_950_000) return [[figures(us / 1_000_000), 's']]
  const s = Math.round(us / 1_000_000)
  if (s < 3600) return [[Math.floor(s / 60), 'min'], [two(s % 60), 's']]
  return [[Math.floor(s / 3600), 'h'], [two(Math.floor((s % 3600) / 60)), 'min']]
}

/** `850 µs`, `189 ms`, `1.24 s`, `2 min 05 s`: microseconds, units spelled apart. */
export function time(us) {
  if (!Number.isFinite(us)) return '—'
  return measure(us).map((part) => part.join(' ')).join(' ')
}

/** `850µs`, `12.3ms`, `1.24s`, `2m 05s`: the same, where there is less room. */
export function duration(us) {
  if (!Number.isFinite(us)) return '—'
  return measure(us).map(([n, unit]) => `${n}${unit === 'min' ? 'm' : unit}`).join(' ')
}

/** How long a point of a chart covers: `10 min`, `1 h`. */
export const bucket = (seconds) => (seconds < 3600 ? `${seconds / 60} min` : `${seconds / 3600} h`)

/** "12s ago". */
export function ago(iso, now = Date.now()) {
  const seconds = (now - Date.parse(iso)) / 1000
  if (Number.isNaN(seconds)) return ''
  if (seconds < 1) return 'just now'
  if (seconds < 60) return `${Math.floor(seconds)}s ago`
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ago`
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h ago`
  return `${Math.floor(seconds / 86400)}d ago`
}

export function absolute(iso) {
  const at = new Date(iso)
  return Number.isNaN(at.getTime()) ? iso : at.toLocaleString()
}

export function average(row) {
  return row.count ? Math.floor(row.sum_us / row.count) : 0
}

export const KINDS = [
  { key: 'request', label: 'Requests' },
  { key: 'job', label: 'Jobs' },
  { key: 'command', label: 'Commands' },
  { key: 'scheduled_task', label: 'Scheduled' },
  { key: 'other', label: 'Other' },
  { key: 'page', label: 'Page views' },
  { key: 'browser', label: 'API calls (browser)' },
]

/** A case's severities, the least first. */
export const SEVERITIES = ['low', 'medium', 'high', 'critical']

export const TYPES = {
  request: 'Requests',
  query: 'Queries',
  cache: 'Cache',
  http_client: 'Outgoing HTTP',
  job: 'Queued jobs',
  mail: 'Mail',
  notification: 'Notifications',
  event: 'Events',
  scheduled_task: 'Scheduled tasks',
  command: 'Commands',
  exception: 'Exceptions',
  log: 'Logs',
  model: 'Models',
  view: 'Views',
  broadcast: 'Broadcasts',
  session: 'Sessions',
  auth_attempt: 'Auth attempts',
  n_plus_one: 'N+1 queries',
  slow: 'Slow',
  custom: 'Custom',
}

export function isNPlusOne(tags) {
  return tags.includes('n_plus_one') || tags.includes('n+1')
}

/** The colour family for an HTTP status. */
export function statusTone(status) {
  if (status >= 500) return 'bad'
  if (status >= 400) return 'warn'
  if (status >= 300) return 'info'
  return 'ok'
}

/** A case's id for a fingerprint: 16 hex digits of 64-bit FNV-1a over its UTF-8 bytes (`cases::case_id`). */
export function caseId(key) {
  const MASK = (1n << 64n) - 1n
  let hash = 0xcbf29ce484222325n
  for (const byte of new TextEncoder().encode(key)) {
    hash ^= BigInt(byte)
    hash = (hash * 0x100000001b3n) & MASK
  }
  return hash.toString(16).padStart(16, '0')
}

/** The `p`th percentile (0–100) of a list of numbers, nearest-rank; null when empty. */
export function percentile(values, p) {
  const sorted = values.toSorted((a, b) => a - b)
  if (!sorted.length) return null
  return sorted[Math.max(1, Math.ceil((p / 100) * sorted.length)) - 1]
}

/** `1,234`. */
export function count(n) {
  return n === null || n === undefined ? '—' : Math.round(n).toLocaleString()
}

/** The time ranges the header offers, with the bucket length each reads. */
export const RANGES = [
  { key: '1h', name: 'last hour', period: 60, hours: 1 },
  { key: '6h', name: 'last 6 hours', period: 600, hours: 6 },
  { key: '24h', name: 'last 24 hours', period: 600, hours: 24 },
  { key: '7d', name: 'last 7 days', period: 3600, hours: 168 },
]

/** `0.42`, `4.20`, `42.0`, `420`: a rate with as many decimals as it needs, and never `0` for a little. */
export function rate(n) {
  if (n === 0) return '0'
  if (n < 0.005) return '<0.01'
  return n < 99.95 ? figures(n) : Math.round(n).toLocaleString()
}

/** `45%`, `4.5%`, and never `0%` for a little. */
export function percent(n) {
  if (n > 0 && n < 0.05) return '<0.1%'
  return `${Math.abs(n) < 9.95 ? Math.round(n * 10) / 10 : Math.round(n)}%`
}

/** `1 job`, `2 jobs`. */
export const plural = (n, one, many = `${one}s`) => `${count(n)} ${n === 1 ? one : many}`

/** Totals over series points: `{ count, sum_us, max_us, average_us }`. */
export function totals(points) {
  let n = 0
  let sum = 0
  let max = 0
  for (const p of points) {
    n += p.count
    sum += p.sum_us
    max = Math.max(max, p.max_us)
  }
  return { count: n, sum_us: sum, max_us: max, average_us: n ? Math.floor(sum / n) : 0 }
}

/**
 * A family's short, stable id — the server's `family_id`: FNV-1a over the
 * type, a newline and the key. What a URL carries instead of the key, which
 * for a query is its SQL.
 */
export function familyId(type, key) {
  return caseId(`${type}\n${key}`)
}

/** The drill-down page for one family of one type, by id. */
export function issueRoute(type, key) {
  return { name: 'issue', params: { type, id: familyId(type, key) } }
}

/** An entry's family key: its fingerprint, or its summary when it has none. */
export function familyKey(entry) {
  return entry.family_hash || entry.summary
}

/**
 * Add up aggregate histograms (`{ slot: count }`, as the API sends them).
 * Rows written before histograms were kept have none and add nothing.
 */
export function mergeHistograms(histograms) {
  const out = {}
  for (const h of histograms) {
    if (!h) continue
    for (const [slot, n] of Object.entries(h)) out[slot] = (out[slot] || 0) + n
  }
  return out
}

/**
 * The `p`th percentile, in microseconds, of a merged histogram — the same
 * reading as the server's `aggregate::percentile`: slot `s ≥ 1` holds
 * `[2^((s-1)/4), 2^(s/4))` µs; the nearest rank is placed inside its slot by
 * how far into the slot's count it falls, and never above `max` (the
 * slowest, known exactly). `null` when empty.
 */
export function histogramPercentile(histogram, p, max) {
  const slots = Object.entries(histogram).map(([s, n]) => [Number(s), n]).sort((a, b) => a[0] - b[0])
  const total = slots.reduce((t, [, n]) => t + n, 0)
  if (!total) return null
  const rank = Math.max(1, Math.ceil((p / 100) * total))
  let seen = 0
  const [slot, n] = slots.find(([, n]) => (seen += n) >= rank)
  if (slot === 0) return 0
  return Math.min(Math.round(2 ** ((slot - 1 + (rank - seen + n) / n) / 4)), max ?? Infinity)
}

/**
 * What a recorded unit of work is, by its kind — what the dashboard calls it.
 * (Lookout stores each one, with everything it did, as a "batch"; that is
 * its storage, not what anyone is looking at.)
 */
export const KIND_NAME = {
  request: 'Request',
  job: 'Job',
  command: 'Command',
  scheduled_task: 'Scheduled task',
  other: 'Other work',
  page: 'Page view',
  browser: 'API call',
}

const KIND_PATH = {
  request: 'requests',
  job: 'jobs',
  command: 'commands',
  scheduled_task: 'tasks',
  other: 'other',
  page: 'page-views',
  browser: 'api-calls',
}

/** The kind a path's first part stands for: `page-views` is `page`. */
export const kindAt = (segment) => Object.keys(KIND_PATH).find((kind) => KIND_PATH[kind] === segment)

/** The page of one request, job, page view or API call: `/requests/<id>`, and so on. */
export function itemRoute(b) {
  const segment = KIND_PATH[b.kind]
  return segment ? { name: 'item', params: { kind: segment, id: b.id } } : { name: 'batch', params: { id: b.id } }
}
