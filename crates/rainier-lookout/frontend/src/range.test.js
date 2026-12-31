import { expect, test } from 'vitest'
import { followsNow, formatDay, parseDay, parseRange, rangeQuery } from './range.js'

const now = new Date(2026, 2, 10, 6, 0).getTime()

test('a day is a real one, in local time', () => {
  expect(parseDay('2026-03-02')).toEqual(new Date(2026, 2, 2))
  for (const bad of ['2026-02-30', '2026-3-2', '2025-13-01', '', undefined, ['2026-03-02']]) expect(parseDay(bad)).toBeNull()
  expect(formatDay(new Date(2026, 0, 5))).toBe('2026-01-05')
})

test('a preset runs up to now', () => {
  expect(parseRange({ range: '1h' }, now)).toMatchObject({ key: '1h', since: new Date(now - 3_600_000).toISOString(), until: null, period: 60, minutes: 60, preset: true })
  for (const query of [{}, { range: 'soon' }, { range: 'custom' }, { range: 'custom', from: '2026-03-04', to: '2026-03-02' }]) expect(parseRange(query, now).key).toBe('24h')
})

test('a custom range is whole days, and its rate is over the part that has happened', () => {
  const past = parseRange({ range: 'custom', from: '2026-03-02', to: '2026-03-03' }, now)
  expect(past).toMatchObject({ key: 'custom', since: new Date(2026, 2, 2).toISOString(), period: 600, preset: false })
  expect(Math.round(past.minutes)).toBe(2 * 24 * 60)
  expect(past.label).toBe('Mar 2 – Mar 3')
  const today = parseRange({ range: 'custom', from: '2026-03-10', to: '2026-03-10' }, now)
  expect(today).toMatchObject({ label: 'Mar 10', minutes: 360 })
  expect(parseRange({ range: 'custom', from: '2026-03-10', to: '2026-03-10' }, new Date(2026, 2, 10).getTime()).minutes).toBe(1)
  expect(parseRange({ range: 'custom', from: '2026-02-01', to: '2026-03-01' }, now).period).toBe(3600)
})

test('only a range that includes today follows now', () => {
  expect(followsNow(parseRange({ range: '7d' }, now), now)).toBe(true)
  expect(followsNow(parseRange({ range: 'custom', from: '2026-03-08', to: '2026-03-10' }, now), now)).toBe(true)
  expect(followsNow(parseRange({ range: 'custom', from: '2026-03-08', to: '2026-03-09' }, now), now)).toBe(false)
})

test('what travels to the next page', () => {
  expect(rangeQuery({ q: 'x' })).toEqual({})
  expect(rangeQuery({ range: '7d', from: '2026-03-02', q: 'x' })).toEqual({ range: '7d' })
  expect(rangeQuery({ range: 'custom', from: '2026-03-02', to: '2026-03-03' })).toEqual({ range: 'custom', from: '2026-03-02', to: '2026-03-03' })
  expect(rangeQuery({ range: 'custom', from: ['a'], to: null })).toEqual({ range: 'custom' })
})
