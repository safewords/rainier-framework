// What a recorded entry says, by type. The names are the ones the recorder
// writes (`src/subscriber.rs`, `src/recorder.rs`, `src/watchers/exceptions.rs`).
import { plural, statusTone } from './format.js'

const has = (entry, tag) => entry.tags.includes(tag)
const pill = (tone, text) => ({ tone, text: String(text) })

/** An exception, taken apart. `message` is without its kind, which `summary` starts with. */
export function exceptionOf({ content, summary }) {
  const { message = summary, sources = [], backtrace = '' } = content?.exception ?? {}
  return { kind: content?.kind_label ?? null, message, sources, frames: content?.frames ?? [], backtrace }
}

/** Hit, miss, or null for what is neither (a put, a forget). */
export const cacheHit = (entry) => (has(entry, 'hit') ? true : has(entry, 'miss') ? false : null)

const OUTCOME = { processed: 'ok', released: 'warn', failed: 'bad', timed_out: 'bad' }
const LEVEL = { error: 'bad', warn: 'warn', info: 'info' }

/** How it went, as a pill: a status, an outcome, a level. Null when there is nothing to say. */
export function outcome(entry) {
  const { type, content } = entry
  if (type === 'cache') {
    const hit = cacheHit(entry)
    return hit === null ? null : hit ? pill('ok', 'hit') : pill('warn', 'miss')
  }
  if (type === 'log' && content?.level) return pill(LEVEL[content.level.toLowerCase()] || 'neutral', content.level)
  if (type === 'job') {
    // Queueing a job is recorded as well as running it.
    if (entry.family_hash?.startsWith('dispatch:')) return pill('neutral', 'queued')
    const ended = content?.['rainier.job.outcome']
    if (ended) return pill(OUTCOME[ended] || 'neutral', ended.replaceAll('_', ' '))
  }
  const status = content?.['http.response.status_code']
  if (status) return pill(statusTone(status), status)
  if (has(entry, 'failed')) return pill('bad', 'failed')
  if (content?.['mail.recipients']) return pill('neutral', `to ${plural(content['mail.recipients'], 'recipient')}`)
  return null
}

/** The slow work a `slow` entry points at. */
export const slowOf = ({ content }) => ({ what: content.family, type: content.entry_type, threshold_us: content.threshold_ms * 1000 })

/** The repeats behind an `n_plus_one` entry. */
export const repeatsOf = ({ content, duration_us }) => ({ sql: content.sql, count: content.count, average_us: duration_us / content.count })
