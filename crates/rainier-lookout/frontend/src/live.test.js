import { mount } from '@vue/test-utils'
import { nextTick, ref } from 'vue'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { config } from './config.js'
import { createLive, createStream, mergePulse, usePolling } from './live.js'

let sources
class Source extends EventTarget {
  constructor(url) {
    super()
    this.url = url
    this.close = vi.fn()
    sources.push(this)
  }
  say(type, data) {
    this.dispatchEvent(new MessageEvent(type, { data: typeof data === 'string' ? data : JSON.stringify(data) }))
  }
}
let visible
beforeEach(() => {
  vi.useFakeTimers()
  sources = []
  visible = 'visible'
  vi.stubGlobal('EventSource', Source)
  vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visible)
  config.stream = true
  localStorage.clear()
})
afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})
const look = (state) => {
  visible = state
  document.dispatchEvent(new Event('visibilitychange'))
}

test('Live is remembered', async () => {
  const live = createLive()
  expect(live.value).toBe(false)
  live.value = true
  await nextTick()
  expect(createLive().value).toBe(true)
  live.value = false
  await nextTick()
  expect(createLive().value).toBe(false)
})

test('one connection, only while Live is on and somebody is looking', async () => {
  const live = ref(false)
  const stream = createStream(live)
  expect(sources).toHaveLength(0)
  live.value = true
  await nextTick()
  expect(sources[0].url).toBe('/api/stream')
  look('visible')
  expect(sources).toHaveLength(1)
  sources[0].say('open')
  expect(stream.connected.value).toBe(true)
  look('hidden')
  expect(sources[0].close).toHaveBeenCalled()
  expect(stream.connected.value).toBe(false)
  look('visible')
  expect(sources).toHaveLength(2)
  stream.dispose()
  expect(sources[1].close).toHaveBeenCalled()
  look('hidden')
  look('visible')
  live.value = false
  live.value = true
  await nextTick()
  expect(sources).toHaveLength(2)
})

test('no stream where the server has it off', () => {
  config.stream = false
  createStream(ref(true))
  expect(sources).toHaveLength(0)
})

test('news reaches who asked for it, until they stop', () => {
  const stream = createStream(ref(true))
  const [batch, pulse] = [vi.fn(), vi.fn()]
  const off = [stream.subscribe(batch), stream.subscribePulse(pulse)]
  const [source] = sources
  source.say('batch', { id: 1 })
  source.say('batch', 'not json')
  source.say('pulse', { request: {} })
  source.say('pulse', 'not json')
  source.say('reset', '')
  expect(batch.mock.calls).toEqual([[{ id: 1 }], [null], [null]])
  expect(pulse.mock.calls).toEqual([[{ request: {} }], [null]])
  source.say('open')
  source.say('error')
  expect(stream.connected.value).toBe(false)
  for (const stop of off) stop()
  source.say('reset', '')
  expect(batch).toHaveBeenCalledTimes(3)
  expect(pulse).toHaveBeenCalledTimes(2)
})

function poll(refresh, every, options, isLive = true) {
  const live = ref(isLive)
  const stream = createStream(live)
  const page = mount({ template: '<p />', setup: () => usePolling(refresh, every, options) }, { global: { provide: { live, stream } } })
  return { live, stream, page }
}
const pass = (ms) => vi.advanceTimersByTimeAsync(ms)

test('without the stream it asks again and again, while somebody is looking', async () => {
  const refresh = vi.fn()
  const { live, page } = poll(refresh, 5000)
  await pass(4999)
  // The page's own first load is not repeated.
  expect(refresh).not.toHaveBeenCalled()
  await pass(1)
  expect(refresh).toHaveBeenCalledTimes(1)
  visible = 'hidden'
  await pass(10_000)
  expect(refresh).toHaveBeenCalledTimes(1)
  visible = 'visible'
  live.value = false
  await pass(10_000)
  expect(refresh).toHaveBeenCalledTimes(1)
  live.value = true
  await pass(5000)
  expect(refresh).toHaveBeenCalledTimes(2)
  page.unmount()
  await pass(20_000)
  expect(refresh).toHaveBeenCalledTimes(2)
})

test('a slow server is not asked again while it is still answering', async () => {
  let answer
  const refresh = vi.fn(() => new Promise((resolve) => (answer = resolve)))
  poll(refresh, 1000)
  await pass(5000)
  expect(refresh).toHaveBeenCalledTimes(1)
  answer()
  await pass(1000)
  expect(refresh).toHaveBeenCalledTimes(2)
})

test('with the stream it asks when there is news, together, and once a minute anyway', async () => {
  const refresh = vi.fn()
  poll(refresh, 10_000)
  const [source] = sources
  source.say('open')
  await pass(0)
  // Connecting catches up on what came before.
  expect(refresh).toHaveBeenCalledTimes(1)
  await pass(9000)
  expect(refresh).toHaveBeenCalledTimes(1)
  source.say('batch', { id: 1 })
  source.say('batch', { id: 2 })
  await pass(0)
  expect(refresh).toHaveBeenCalledTimes(2)
  source.say('batch', { id: 3 })
  await pass(4999)
  expect(refresh).toHaveBeenCalledTimes(2)
  await pass(1)
  expect(refresh).toHaveBeenCalledTimes(3)
  // Pulses are for pages of numbers.
  source.say('pulse', {})
  await pass(10_000)
  expect(refresh).toHaveBeenCalledTimes(3)
  await pass(60_000)
  expect(refresh).toHaveBeenCalledTimes(4)
  visible = 'hidden'
  await pass(60_000)
  expect(refresh).toHaveBeenCalledTimes(4)
})

test('news that comes during a refresh is not missed', async () => {
  let answer
  const refresh = vi.fn(() => new Promise((resolve) => (answer = resolve)))
  const { page } = poll(refresh, 2000)
  sources[0].say('open')
  await pass(0)
  sources[0].say('batch', { id: 1 })
  await pass(5000)
  expect(refresh).toHaveBeenCalledTimes(1)
  answer()
  await pass(0)
  expect(refresh).toHaveBeenCalledTimes(2)
  sources[0].say('batch', { id: 2 })
  page.unmount()
  answer()
  await pass(5000)
  expect(refresh).toHaveBeenCalledTimes(2)
})

test('news that waits its turn is dropped with the page', async () => {
  const refresh = vi.fn()
  const { page } = poll(refresh, 10_000)
  sources[0].say('open')
  await pass(0)
  sources[0].say('batch', { id: 1 })
  page.unmount()
  await pass(20_000)
  expect(refresh).toHaveBeenCalledTimes(1)
})

test('numbers move with every pulse, before the page is loaded again', async () => {
  const [refresh, onPulse] = [vi.fn(), vi.fn()]
  poll(refresh, 10_000, { on: 'counts', onPulse })
  const [source] = sources
  source.say('open')
  await pass(6000)
  refresh.mockClear()
  source.say('batch', { id: 1 })
  await pass(0)
  expect(refresh).not.toHaveBeenCalled()
  source.say('pulse', { request: 1 })
  source.say('reset', '')
  expect(onPulse.mock.calls).toEqual([[{ request: 1 }]])
  await pass(0)
  expect(refresh).toHaveBeenCalledTimes(1)
})

test('a page with both hears both', async () => {
  const refresh = vi.fn()
  poll(refresh, 2000, { on: 'both' })
  const [source] = sources
  source.say('open')
  for (const type of ['batch', 'pulse']) {
    await pass(5000)
    refresh.mockClear()
    source.say(type, {})
    await pass(0)
    expect(refresh).toHaveBeenCalledTimes(1)
  }
})

test('a pulse is folded into what is drawn', () => {
  const point = (bucket_start, count) => ({ bucket_start, count })
  const series = { data: [point('01', 1), point('02', 2)] }
  const pulse = (...points) => ({ request: { 60: points } })
  expect(mergePulse(series, pulse(point('02', 5), point('03', 1)), 'request', 60)).toBe(true)
  expect(series.data).toEqual([point('02', 5), point('03', 1)])
  // Older than anything drawn.
  expect(mergePulse(series, pulse(point('00', 9)), 'request', 60)).toBe(false)
  expect(mergePulse(series, pulse(point('03', 9)), 'job', 60)).toBe(false)
  expect(mergePulse(null, pulse(point('03', 9)), 'request', 60)).toBe(false)
  const empty = { data: [] }
  mergePulse(empty, pulse(point('03', 1)), 'request', 60)
  expect(empty.data).toEqual([])
})
