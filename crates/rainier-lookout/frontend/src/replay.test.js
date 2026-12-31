// @vitest-environment node
import { expect, test } from 'vitest'
import { GAP_MS, stitch, unpack } from './replay.js'
import { RECORDING } from './test/fixtures/recording.js'

const META = 4
const event = (timestamp, type = 3, more = {}) => ({ type, timestamp, ...more })

test('unpacks what the recorder uploads', async () => {
  const events = await unpack(RECORDING)
  expect(events.length).toBeGreaterThan(1)
  expect(events[0]).toHaveProperty('timestamp')
  await expect(unpack('bm90IGd6aXA=')).rejects.toThrow()
})

test('pieces join in order, without the hours between them', () => {
  const joined = stitch([[event(10_000_000, META), event(10_000_500)], [event(1000, META), event(2000)]])
  expect(joined.map((e) => e.timestamp)).toEqual([1000, 2000, 2000 + GAP_MS, 2500 + GAP_MS])
})

test('pieces that overlap, or follow closely, keep their times', () => {
  expect(stitch([[event(1000, META), event(5000)], [event(4000, META), event(5500)]]).map((e) => e.timestamp)).toEqual([1000, 4000, 5000, 5500])
})

test('a piece that does not say how big the page was borrows it', () => {
  const joined = stitch([[event(1000, META, { data: { width: 390 } }), event(1100)], [event(1200, 2)]])
  expect(joined.map((e) => e.type)).toEqual([META, 3, META, 2])
  expect(joined[2]).toMatchObject({ timestamp: 1200, data: { width: 390 } })
})

test('what is not a recording is left out', () => {
  expect(stitch([null, [], [{ type: 3 }, null], [event(1), event(0)]]).map((e) => e.timestamp)).toEqual([0, 1])
  expect(stitch([])).toEqual([])
})
