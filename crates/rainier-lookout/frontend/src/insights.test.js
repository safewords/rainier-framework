import { expect, test } from 'vitest'
import { insightRoute, sentence } from './insights.js'

const said = (kind, more) => sentence({ kind, type: 'job', key: 'Send', current: 200, previous: 100, change_percent: 100, ...more }, 30)

test.each([
  ['new', {}, 'job Send is new (200 in the last 30 min)'],
  ['rising', {}, 'job Send is up 100% (100 → 200 per 30 min)'],
  ['falling', { change_percent: -50 }, 'job Send is down 50% (100 → 200 per 30 min)'],
  ['slower', { current: 2_000_000, previous: 1_000_000 }, 'job Send is 100% slower (average 1.00 s → 2.00 s)'],
  ['faster', { change_percent: -20 }, 'job Send is 20% faster (average 100 µs → 200 µs)'],
  ['projected', {}, 'job Send may rise 100% if this goes on (100 → about 200)'],
  ['projected', { current: 50, change_percent: -50 }, 'job Send may fall 50% if this goes on (100 → about 50)'],
  ['odd', {}, 'job Send: odd'],
])('%s', (kind, more, text) => expect(said(kind, more)).toBe(text))

test('what it is about', () => {
  expect(said('new', { type: 'exception', key: 'HttpRequest|Internal|order N is missing|at' })).toMatch(/^Internal: order N is missing is new/)
  expect(said('new', { type: 'exception', key: 'odd' })).toMatch(/^odd is new/)
  expect(said('new', { type: 'http_client', key: null })).toMatch(/^outgoing http is new/)
  expect(said('new', { type: 'weather', key: null })).toMatch(/^weather is new/)
  expect(said('new', { type: 'mail', key: 'smtp' })).toMatch(/^smtp is new/)
  expect(said('new', { type: 'query', key: 'x'.repeat(200) })).toMatch(/^query x{83}… is new/)
})

test('where it leads', () => {
  expect(insightRoute({ type: 'job', key: 'Send' }).name).toBe('issue')
  expect(insightRoute({ type: 'request', key: null })).toEqual({ name: 'batches', query: { kind: 'request' } })
  expect(insightRoute({ type: 'cache', key: null })).toEqual({ name: 'entries', params: { type: 'cache' } })
})
