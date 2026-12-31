import { expect, test } from 'vitest'
import * as f from './format.js'

test.each([
  [0, '0 µs', '0µs'],
  [9.94, '9.9 µs', '9.9µs'],
  [9.96, '10 µs', '10µs'],
  [999.4, '999 µs', '999µs'],
  [999.6, '1.00 ms', '1.00ms'],
  [12_340, '12.3 ms', '12.3ms'],
  [99_960, '100 ms', '100ms'],
  // Rounded up to the next unit, never "1000 ms" or "60.0 s".
  [999_600, '1.00 s', '1.00s'],
  [59_960_000, '1 min 00 s', '1m 00s'],
  [125_000_000, '2 min 05 s', '2m 05s'],
  [3_599_600_000, '1 h 00 min', '1h 00m'],
  [7_500_000_000, '2 h 05 min', '2h 05m'],
])('%d µs', (us, long, short) => {
  expect(f.time(us)).toBe(long)
  expect(f.duration(us)).toBe(short)
})
test('no time at all', () => {
  for (const none of [null, undefined, NaN]) {
    expect(f.time(none)).toBe('—')
    expect(f.duration(none)).toBe('—')
  }
})

test('how long a bucket is', () => {
  expect([60, 600, 3600].map(f.bucket)).toEqual(['1 min', '10 min', '1 h'])
})

test('how long ago', () => {
  const now = Date.parse('2026-01-10T12:00:00Z')
  const at = (seconds) => f.ago(new Date(now - seconds * 1000).toISOString(), now)
  expect([-5, 0.5, 59, 61, 7200, 180_000].map(at)).toEqual(['just now', 'just now', '59s ago', '1m ago', '2h ago', '2d ago'])
  expect(f.ago('not a date', now)).toBe('')
  expect(f.ago(new Date().toISOString())).toBe('just now')
  expect(f.absolute('not a date')).toBe('not a date')
  expect(f.absolute('2026-01-10T12:00:00Z')).toContain('2026')
})

test('numbers', () => {
  expect([null, undefined, 0, 1234.4].map(f.count)).toEqual(['—', '—', '0', '1,234'])
  expect([0, 0.004, 0.42, 4.2, 42, 420, 4200].map(f.rate)).toEqual(['0', '<0.01', '0.42', '4.20', '42.0', '420', '4,200'])
  expect([0, 0.04, 4.54, 9.96, 45.4, -3.21].map(f.percent)).toEqual(['0%', '<0.1%', '4.5%', '10%', '45%', '-3.2%'])
  expect([f.plural(1, 'job'), f.plural(0, 'job'), f.plural(2, 'query', 'queries')]).toEqual(['1 job', '0 jobs', '2 queries'])
})

test('totals and averages', () => {
  expect(f.average({ count: 0, sum_us: 0 })).toBe(0)
  expect(f.average({ count: 3, sum_us: 100 })).toBe(33)
  expect(f.totals([])).toEqual({ count: 0, sum_us: 0, max_us: 0, average_us: 0 })
  expect(f.totals([{ count: 1, sum_us: 10, max_us: 10 }, { count: 2, sum_us: 50, max_us: 30 }])).toEqual({ count: 3, sum_us: 60, max_us: 30, average_us: 20 })
})

test('percentiles of a list, by nearest rank', () => {
  expect(f.percentile([], 50)).toBeNull()
  expect(f.percentile([30, 10, 20], 50)).toBe(20)
  expect(f.percentile([30, 10, 20], 0)).toBe(10)
  expect(f.percentile([1000, 9], 99)).toBe(1000)
})

// The same numbers as the crate's own test of `aggregate::percentile`.
test('percentiles of a histogram, read as the server reads them', () => {
  expect(f.histogramPercentile({}, 50, 100)).toBeNull()
  expect(f.histogramPercentile({ 0: 10 }, 99, 100)).toBe(0)
  // All in one slot: placed by rank inside it, and never over the slowest.
  expect(f.histogramPercentile({ 5: 1 }, 50, 100)).toBe(2)
  expect(f.histogramPercentile({ 41: 4 }, 50, null)).toBe(Math.round(2 ** (40.5 / 4)))
  expect(f.histogramPercentile({ 41: 4 }, 99, 1100)).toBe(1100)
  const mixed = { 9: 90, 41: 10 }
  expect(f.histogramPercentile(mixed, 50, 1e9)).toBeLessThan(5)
  expect(f.histogramPercentile(mixed, 95, 1e9)).toBeGreaterThan(1000)
  expect(f.mergeHistograms([{ 1: 2 }, undefined, { 1: 1, 4: 5 }])).toEqual({ 1: 3, 4: 5 })
})

test('ids are the ones the server works out', () => {
  // FNV-1a's published values, and one over more than ASCII.
  expect(f.caseId('')).toBe('cbf29ce484222325')
  expect(f.caseId('a')).toBe('af63dc4c8601ec8c')
  expect(f.caseId('é')).toHaveLength(16)
  expect(f.familyId('query', 'SELECT 1')).toBe(f.caseId('query\nSELECT 1'))
  expect(f.issueRoute('job', 'Send')).toEqual({ name: 'issue', params: { type: 'job', id: f.familyId('job', 'Send') } })
  expect(f.familyKey({ family_hash: null, summary: 'x' })).toBe('x')
  expect(f.familyKey({ family_hash: 'h', summary: 'x' })).toBe('h')
})

test('where a unit of work has its page', () => {
  expect(f.itemRoute({ kind: 'page', id: '7' })).toEqual({ name: 'item', params: { kind: 'page-views', id: '7' } })
  expect(f.itemRoute({ kind: 'ritual', id: '7' })).toEqual({ name: 'batch', params: { id: '7' } })
  expect(f.kindAt('page-views')).toBe('page')
  expect(f.kindAt(undefined)).toBeUndefined()
})

test('tones and tags', () => {
  expect([200, 302, 404, 500].map(f.statusTone)).toEqual(['ok', 'info', 'warn', 'bad'])
  expect([['n+1'], ['n_plus_one'], ['slow']].map(f.isNPlusOne)).toEqual([true, true, false])
})
