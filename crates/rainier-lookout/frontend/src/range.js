import { computed } from 'vue'
import { useRoute } from 'vue-router'

import { RANGES } from './format.js'

const DAY = /^\d{4}-\d{2}-\d{2}$/

/** `YYYY-MM-DD` in local time, or null. */
export function parseDay(value) {
  if (typeof value !== 'string' || !DAY.test(value)) return null
  const [y, m, d] = value.split('-').map(Number)
  const date = new Date(y, m - 1, d)
  if (date.getFullYear() !== y || date.getMonth() !== m - 1 || date.getDate() !== d) return null
  return date
}

export function formatDay(date) {
  const y = date.getFullYear()
  const m = String(date.getMonth() + 1).padStart(2, '0')
  const d = String(date.getDate()).padStart(2, '0')
  return `${y}-${m}-${d}`
}

function dayLabel(date) {
  return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

/**
 * The window the header selected, from the route query.
 * Presets run up to now. A custom range is `range=custom&from&to` as local
 * dates, inclusive. Missing or unusable values are the last 24 hours.
 */
export function parseRange(query, now = Date.now()) {
  const from = parseDay(query.from)
  const to = parseDay(query.to)
  if (query.range === 'custom' && from && to && to >= from) {
    const end = new Date(to.getFullYear(), to.getMonth(), to.getDate(), 23, 59, 59, 999)
    return {
      key: 'custom',
      label: from.getTime() === to.getTime() ? dayLabel(from) : `${dayLabel(from)} – ${dayLabel(to)}`,
      since: from.toISOString(),
      until: end.toISOString(),
      period: end - from <= 5 * 86_400_000 ? 600 : 3600,
      // Up to now: the rest of today has not happened, and would halve a rate.
      minutes: Math.max(1, (Math.min(now, end) - from) / 60_000),
      preset: false,
    }
  }
  const preset = RANGES.find((r) => r.key === query.range) || RANGES[2]
  return {
    key: preset.key,
    label: preset.key,
    since: new Date(now - preset.hours * 3600 * 1000).toISOString(),
    until: null,
    period: preset.period,
    minutes: preset.hours * 60,
    preset: true,
  }
}

/** A preset, or a custom range that still includes today: charts may follow now. */
export function followsNow(range, now = Date.now()) {
  if (!range.until) return true
  const start = new Date(now)
  start.setHours(0, 0, 0, 0)
  return Date.parse(range.until) >= start.getTime()
}

/** The query keys that name the window, copied onto the next page. */
export function rangeQuery(query) {
  const out = {}
  if (typeof query.range !== 'string') return out
  out.range = query.range
  if (query.range === 'custom') {
    if (typeof query.from === 'string') out.from = query.from
    if (typeof query.to === 'string') out.to = query.to
  }
  return out
}

/**
 * The header's window, for a page.
 *
 * - `range`: what the header shows, and what labels are written from.
 * - `inWindow`, `overWindow`: "in the last 24h", "the last 24h"; a custom
 *   range by its dates.
 * - `rangeId`: changes only when the viewer picks another window, for a watch.
 * - `currentRange()`: the window as of now. A preset ends now, so a page left
 *   open must ask again before each load; `range` was worked out when the
 *   window was picked, and an hour later "1h" would cover two.
 */
export function useRange() {
  const route = useRoute()
  const range = computed(() => parseRange(route.query))
  return {
    range,
    inWindow: computed(() => (range.value.preset ? `in the last ${range.value.label}` : range.value.label)),
    overWindow: computed(() => (range.value.preset ? `the last ${range.value.label}` : range.value.label)),
    rangeId: computed(() => [range.value.key, route.query.from, route.query.to].join('|')),
    currentRange: () => parseRange(route.query),
  }
}
