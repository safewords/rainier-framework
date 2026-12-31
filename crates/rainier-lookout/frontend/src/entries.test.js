import { expect, test } from 'vitest'
import { cacheHit, exceptionOf, outcome, repeatsOf, slowOf } from './entries.js'

const entry = (type, content, tags = [], more = {}) => ({ type, content, tags, summary: 's', family_hash: null, ...more })

test('an exception, with whatever of it was recorded', () => {
  expect(exceptionOf(entry('exception', null))).toEqual({ kind: null, message: 's', sources: [], frames: [], backtrace: '' })
  const content = { kind_label: 'Internal', exception: { message: 'm', sources: ['a'], backtrace: 'b' }, frames: [1] }
  expect(exceptionOf(entry('exception', content))).toEqual({ kind: 'Internal', message: 'm', sources: ['a'], frames: [1], backtrace: 'b' })
})

test.each([
  ['a hit', entry('cache', {}, ['hit']), { tone: 'ok', text: 'hit' }],
  ['a miss', entry('cache', {}, ['miss']), { tone: 'warn', text: 'miss' }],
  ['a write', entry('cache', {}), null],
  ['a log line', entry('log', { level: 'ERROR' }), { tone: 'bad', text: 'ERROR' }],
  ['a level with no colour', entry('log', { level: 'trace' }), { tone: 'neutral', text: 'trace' }],
  ['a log line with no level', entry('log', null), null],
  ['a job queued', entry('job', {}, [], { family_hash: 'dispatch:Send' }), { tone: 'neutral', text: 'queued' }],
  ['a job that ran out of time', entry('job', { 'rainier.job.outcome': 'timed_out' }), { tone: 'bad', text: 'timed out' }],
  ['a job that ended in a new way', entry('job', { 'rainier.job.outcome': 'parked' }), { tone: 'neutral', text: 'parked' }],
  ['a job that only failed', entry('job', {}, ['failed']), { tone: 'bad', text: 'failed' }],
  ['a status', entry('http_client', { 'http.response.status_code': 404 }), { tone: 'warn', text: '404' }],
  ['no answer', entry('http_client', {}, ['failed']), { tone: 'bad', text: 'failed' }],
  ['mail to one', entry('mail', { 'mail.recipients': 1 }), { tone: 'neutral', text: 'to 1 recipient' }],
  ['nothing to say', entry('view', null), null],
])('%s', (_name, given, said) => expect(outcome(given)).toEqual(said))

test('the rest', () => {
  expect(cacheHit(entry('cache', {}))).toBeNull()
  expect(slowOf(entry('slow', { family: 'q', entry_type: 'query', threshold_ms: 100 }))).toEqual({ what: 'q', type: 'query', threshold_us: 100_000 })
  expect(repeatsOf({ content: { sql: 'q', count: 4 }, duration_us: 100 })).toEqual({ sql: 'q', count: 4, average_us: 25 })
})
