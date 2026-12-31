// Insights as sentences, and where each one leads.
import { count, issueRoute, percent, time, TYPES } from './format.js'

const SINGULAR = {
  request: 'route',
  query: 'query',
  job: 'job',
  http_client: 'outgoing request',
  cache: 'cache',
  command: 'command',
  scheduled_task: 'scheduled task',
}

const shorten = (text, n = 90) => (text.length > n ? `${text.slice(0, n - 1)}…` : text)

function subject({ type, key }) {
  if (!key) return (TYPES[type] || type).toLowerCase()
  if (type === 'exception') {
    // `source|kind|message|where`: the kind and the message are what it says.
    const [, kind, message] = key.split('|')
    return shorten(message ? `${kind}: ${message}` : key)
  }
  return shorten(SINGULAR[type] ? `${SINGULAR[type]} ${key}` : key)
}

/** `window` is how many minutes are compared with the same number before. */
export function sentence(insight, window) {
  const what = subject(insight)
  const { kind, current, previous } = insight
  const change = percent(Math.abs(insight.change_percent))
  const counts = `(${count(previous)} → ${count(current)} per ${window} min)`
  const times = `(average ${time(previous)} → ${time(current)})`
  switch (kind) {
    case 'new':
      return `${what} is new (${count(current)} in the last ${window} min)`
    case 'rising':
      return `${what} is up ${change} ${counts}`
    case 'falling':
      return `${what} is down ${change} ${counts}`
    case 'slower':
      return `${what} is ${change} slower ${times}`
    case 'faster':
      return `${what} is ${change} faster ${times}`
    case 'projected':
      return `${what} may ${current >= previous ? 'rise' : 'fall'} ${change} if this goes on (${count(Math.round(previous))} → about ${count(Math.round(current))})`
    default:
      return `${what}: ${kind}`
  }
}

export function insightRoute({ type, key }) {
  if (key) return issueRoute(type, key)
  if (type === 'request') return { name: 'batches', query: { kind: 'request' } }
  return { name: 'entries', params: { type } }
}
