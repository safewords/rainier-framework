import { beforeEach, expect, test, vi } from 'vitest'
import { api } from './api.js'

const answer = (status, body) => new Response(body === undefined ? null : typeof body === 'string' ? body : JSON.stringify(body), { status })
let fetch
beforeEach(() => {
  fetch = vi.fn(async () => answer(200, { data: [] }))
  vi.stubGlobal('fetch', fetch)
})
const failure = (promise) => promise.then(() => expect.unreachable(), (error) => error)

test('what is not chosen is not sent', async () => {
  await api.batches({ kind: 'request', q: '', user: null, before: undefined, slow: false, exception: true, limit: 0 })
  expect(fetch.mock.calls[0][0]).toBe('/api/batches?kind=request&exception=1&limit=0')
  await api.status()
  expect(fetch.mock.calls[1][0]).toBe('/api/status')
})

test('an id is one part of the path, whatever is in it', async () => {
  await api.modelChanges('shop::Post/7', { limit: 5 })
  expect(fetch.mock.calls[0][0]).toBe('/api/models/shop%3A%3APost%2F7?limit=5')
})

test('what changes something carries the header the server asks for', async () => {
  await api.actOnCase('c1', { action: 'resolve' })
  const [url, options] = fetch.mock.calls[0]
  expect(url).toBe('/api/cases/c1')
  expect(options).toMatchObject({ method: 'POST', body: '{"action":"resolve"}', headers: { 'X-Lookout': '1', 'Content-Type': 'application/json' } })
  fetch.mockResolvedValue(answer(204))
  await expect(api.clear()).resolves.toBeNull()
  expect(fetch.mock.calls[1][1]).toMatchObject({ method: 'DELETE', headers: { 'X-Lookout': '1' } })
  expect(fetch.mock.calls[1][1].headers).not.toHaveProperty('Content-Type')
})

test('a refusal says what the server said, and which fields', async () => {
  fetch.mockResolvedValue(answer(422, { message: 'The note is too long.', errors: { note: ['Too long.'] } }))
  expect(await failure(api.actOnCase('c1', {}))).toMatchObject({ status: 422, message: 'The note is too long.', errors: { note: ['Too long.'] } })
})

test('a page that is not JSON is still an error with a sentence', async () => {
  fetch.mockResolvedValue(answer(404, '<h1>Not here</h1>'))
  expect(await failure(api.batch('x'))).toMatchObject({ status: 404, message: 'Lookout answered with an error (404).', errors: null })
})

test('no server at all', async () => {
  fetch.mockRejectedValue(new TypeError('Failed to fetch'))
  expect(await failure(api.status())).toMatchObject({ status: 0, message: 'Lookout could not be reached.' })
})
