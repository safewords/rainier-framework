import { expect, test } from 'vitest'
import { countLines, timeLines, placeLabels } from './charts.js'

const point = (t, count, average_us, p90_us = null) => ({ bucket_start: t, count, average_us, p90_us, p95_us: null, p99_us: null })
const series = { data: [point('a', 2, 10, 15), point('b', 0, 0), point('c', 4, 30)], forecast: [{ bucket_start: 'd', count: 5, average_us: 40 }] }

test('counts, and the forecast from the last of them', () => {
  const [line, ahead] = countLines(series, { label: 'Requests', color: 'indigo', per: 0.5 })
  expect(line).toEqual({ label: 'Requests', color: 'indigo', points: [{ t: 'a', v: 1 }, { t: 'b', v: 0 }, { t: 'c', v: 2 }] })
  expect(ahead).toEqual({ label: 'Forecast', color: 'indigo', dashed: true, points: [{ t: 'c', v: 2 }, { t: 'd', v: 2.5 }] })
})

test('a bucket nothing ran in has no time, rather than none taken', () => {
  const [average, p90, p95, p99, ahead] = timeLines(series, { label: 'Avg' })
  expect(average.points).toEqual([{ t: 'a', v: 10 }, { t: 'c', v: 30 }])
  expect(p90.points).toEqual([{ t: 'a', v: 15 }])
  expect([p95.points, p99.points]).toEqual([[], []])
  expect(ahead.points).toEqual([{ t: 'c', v: 30 }, { t: 'd', v: 40 }])
})

test('nothing loaded, nothing counted, nothing forecast', () => {
  expect(countLines(null, { label: 'x' }).map((l) => l.points)).toEqual([[], []])
  expect(timeLines(null, { label: 'x' }).map((l) => l.points)).toEqual([[], [], [], [], []])
  expect(timeLines({ data: [point('b', 0, 0)], forecast: series.forecast }, { label: 'x' }).at(-1).points).toEqual([])
  expect(countLines({ ...series, forecast: [] }, { label: 'x' })[1].points).toEqual([])
})

test('a label is under its own mark, and marks too close for that share one', () => {
  const at = (...xs) => placeLabels(xs.map((x, i) => ({ name: ['p50', 'p90', 'p95', 'p99'][i], x })), 600)
  expect(at(100, 200, 300, 400)).toEqual([{ text: 'p50', x: 100 }, { text: 'p90', x: 200 }, { text: 'p95', x: 300 }, { text: 'p99', x: 400 }])
  expect(at(100, 300, 310, 400)).toEqual([{ text: 'p50', x: 100 }, { text: 'p90 p95', x: 305 }, { text: 'p99', x: 400 }])
  // The one that joins reaches the one before it.
  expect(at(100, 300, 330, 340)).toEqual([{ text: 'p50', x: 100 }, { text: 'p90 p95 p99', x: 320 }])
  // Never off either end.
  expect(at(2, 200, 300, 599).map((l) => l.x)).toEqual([13.5, 200, 300, 586.5])
})
