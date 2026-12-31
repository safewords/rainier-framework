// Cases (`cases::Case`): every distinct failure, by fingerprint.
import { caseId } from '../../format.js'
import { FINGERPRINT, FRAMES } from './batches.js'
import { before } from './time.js'

export function kase(fields = {}) {
  const key = fields.key ?? FINGERPRINT
  return {
    id: caseId(key),
    key,
    title: 'Internal: order N is missing',
    failure_kind: 'Internal',
    severity: 'high',
    severity_pinned: false,
    status: 'open',
    first_seen: before(260_000),
    last_seen: before(420),
    occurrences: 14,
    regressions: 0,
    first_batch_id: '0193a002-failed-request',
    recent_batches: ['0193a002-failed-request', '0193b7de-earlier'],
    sources: ['POST /orders', 'job SendReceipt'],
    users: ['42', '77'],
    frames: FRAMES,
    resolved_at: null,
    history: [{ at: before(260_000), action: 'opened', severity: 'high' }],
    ...fields,
  }
}

export const cases = () => [
  kase(),
  kase({ key: 'Job|Timeout|the mail server did not answer', title: 'Timeout: the mail server did not answer', failure_kind: 'Timeout', severity: 'critical', regressions: 2, users: [], sources: ['job SendDigest'], occurrences: 3, last_seen: before(4000), frames: [] }),
  kase({ key: 'HttpRequest|NotFound|post N does not exist', title: 'NotFound: post N does not exist', failure_kind: 'NotFound', severity: 'low', status: 'ignored', occurrences: 1204 }),
  kase({ key: 'HttpRequest|Validation|name is required', title: 'Validation: name is required', failure_kind: null, severity: 'medium', status: 'resolved', sources: [], resolved_at: before(9000) }),
]

/** One with a past: every kind of thing that happens to a case. */
export const oldCase = () =>
  kase({
    regressions: 1,
    severity_pinned: true,
    history: [
      { at: before(260_000), action: 'opened', severity: 'medium' },
      { at: before(200_000), action: 'escalated', severity: 'high' },
      { at: before(190_000), action: 'resolved', note: 'Fixed by checking the order first.' },
      { at: before(90_000), action: 'regressed' },
      { at: before(80_000), action: 'severity', severity: 'high' },
      { at: before(70_000), action: 'merged' },
    ],
  })
