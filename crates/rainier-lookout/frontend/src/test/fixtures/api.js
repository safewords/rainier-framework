// The whole API, answering from the fixtures beside this file. Every story has
// it (`.storybook/preview.js`); a story that needs another answer names only
// that request in its own `parameters.api`.
import { fail, ok } from '../../../.storybook/kit/mockApi.js'
import { FINGERPRINT, all, entry, exceptionEntry, slowRequest, summary } from './batches.js'
import { cases, oldCase } from './cases.js'
import { aggregates, familyOf, insights, modelChanges, models, series } from './numbers.js'
import { status } from './status.js'
import { before } from './time.js'

export const page = (data, next = null) => ok({ data, next })
export const notFound = (what) => fail(404, `No such ${what}.`)

/** Entries of one type, newest first, as if from different requests. */
export function entries(type) {
  const listed = (e, i) => {
    const { ms: _ms, ...rest } = e
    return { ...rest, id: `${type}-${i}`, batch_id: `0193c00${i}-of-${type}`, occurred_at: before(60 + i * 400) }
  }
  const of = {
    exception: () => [exceptionEntry(), exceptionEntry(), entry('exception', 'Timeout: the mail server did not answer', 0, null, { family_hash: 'Job|Timeout|the mail server did not answer' })],
    log: () => [
      entry('log', 'could not reach the mail server', 0, null, { content: { level: 'ERROR', message: 'could not reach the mail server' } }),
      entry('log', 'retrying', 0, null, { content: { level: 'warn', message: 'retrying' } }),
      entry('log', 'digest queued', 0, null, { content: { level: 'info', message: 'digest queued' } }),
      entry('log', 'cache is cold', 0, null, { content: { level: 'debug', message: 'cache is cold' } }),
      entry('log', 'no level', 0, null),
    ],
    mail: () => [entry('mail', 'mail via smtp to 2 recipient(s)', 0, 120, { family_hash: 'smtp', content: { 'mail.transport': 'smtp', 'mail.recipients': 2, 'mail.attachments': 0 } }), entry('mail', 'mail via smtp', 0, 90, { family_hash: 'smtp', tags: ['failed'] })],
    notification: () => [entry('notification', 'notification OrderShipped', 0, 40, { family_hash: 'OrderShipped', content: { 'rainier.notification.name': 'OrderShipped' } })],
    job: () => [
      entry('job', 'SendDigest', 0, 2400, { family_hash: 'SendDigest', content: { 'rainier.job.name': 'SendDigest', 'rainier.job.outcome': 'processed' } }),
      entry('job', 'SendDigest', 0, 9100, { family_hash: 'SendDigest', tags: ['failed'], content: { 'rainier.job.name': 'SendDigest', 'rainier.job.outcome': 'timed_out' } }),
      entry('job', 'ResizeImage', 0, 640, { family_hash: 'ResizeImage', content: { 'rainier.job.outcome': 'released' } }),
      entry('job', 'dispatched SendDigest to mail', 0, 2, { family_hash: 'dispatch:SendDigest', content: { 'rainier.job.name': 'SendDigest' } }),
      entry('job', 'Import', 0, 20, { family_hash: 'Import' }),
    ],
    cache: () => [
      entry('cache', 'cache get posts:1 hit', 0, 1.2, { family_hash: 'get (default)', tags: ['hit'], content: { 'cache.operation': 'get', 'cache.store': 'default', 'cache.key': 'posts:1' } }),
      entry('cache', 'cache get miss', 0, 0.8, { family_hash: 'get', tags: ['miss'], content: { 'cache.operation': 'get' } }),
      entry('cache', 'cache put', 0, 0.9, { family_hash: 'put (default)' }),
    ],
    http_client: () => [
      entry('http_client', 'GET https://api.example.com/rates', 0, 310, { content: { 'http.request.method': 'GET', 'url.full': 'https://api.example.com/rates', 'http.response.status_code': 200 } }),
      entry('http_client', 'POST https://api.example.com/pay', 0, 5000, { tags: ['failed'] }),
      entry('http_client', 'GET https://api.example.com/slow', 0, null),
    ],
  }[type]
  if (of) return of().map(listed)
  return slowRequest().entries.filter((e) => e.type === type).slice(0, 4).map((e, i) => ({ ...e, id: `${type}-${i}`, batch_id: `0193c00${i}-of-${type}` }))
}

const has = (batch, tag) => batch.tags.includes(tag)
function matching(query) {
  return all()
    .filter((b) => !query.kind || b.kind === query.kind)
    .filter((b) => !query.trace || b.trace_id === query.trace)
    .filter((b) => !query.tag || has(b, query.tag))
    .filter((b) => !query.user || b.user_id === query.user)
    .filter((b) => !query.route || b.route_name === query.route)
    .filter((b) => !query.exception || b.has_exception)
    .filter((b) => !query.slow || b.has_slow)
    .filter((b) => !query.q || b.summary.toLowerCase().includes(query.q.toLowerCase()))
    .map(summary)
}

const API = '/_lookout/api'
export const handlers = {
  [`GET ${API}/batches`]: ({ query }) => page(matching(query)),
  [`GET ${API}/batches/:id`]: ({ params }) => {
    const found = all().find((b) => b.id === params.id)
    return found ? ok({ data: found }) : notFound('batch')
  },
  [`GET ${API}/entries/:type`]: ({ params, query }) => {
    const found = entries(params.type)
    return page(query.q ? found.filter((e) => e.summary.toLowerCase().includes(query.q.toLowerCase())) : found)
  },
  [`GET ${API}/aggregates/:type`]: ({ params }) => ok({ data: aggregates(params.type) }),
  [`GET ${API}/series/:type`]: ({ params, query }) => ok(series(params.type, query)),
  [`GET ${API}/models`]: () => ok(models()),
  [`GET ${API}/models/:model`]: () => ok(modelChanges()),
  [`GET ${API}/insights`]: () => ok(insights()),
  [`GET ${API}/cases`]: ({ query }) => page(cases().filter((c) => !query.q || c.title.toLowerCase().includes(query.q.toLowerCase()))),
  [`GET ${API}/cases/:id`]: ({ params }) => {
    const found = params.id === oldCase().id ? oldCase() : cases().find((c) => c.id === params.id)
    return found ? ok({ data: found }) : notFound('case')
  },
  [`GET ${API}/families/:type/:id`]: ({ params }) => {
    const key = familyOf(params.type, params.id)
    return key ? ok({ data: { id: params.id, key } }) : notFound('family')
  },
  [`GET ${API}/status`]: () => ok({ data: status() }),
}
export { FINGERPRINT }
