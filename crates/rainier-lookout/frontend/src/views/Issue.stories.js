import { expect, waitFor, within } from 'storybook/test'
import { fail, never, ok, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import Issue from './Issue.vue'
import { familyId } from '../format.js'
import { entries } from '../test/fixtures/api.js'
import { FINGERPRINT } from '../test/fixtures/batches.js'
import { series } from '../test/fixtures/numbers.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'
import { current } from '../test/router.js'

const SQL = 'SELECT * FROM posts WHERE user_id = ? ORDER BY created_at DESC LIMIT 20'
const of = (type, key) => ({ args: { type, id: familyId(type, key) }, parameters: { page: true, route: `/issues/${type}/${familyId(type, key)}` } })

/** One query, route, job or exception over time: how often, how long, and every occurrence kept. */
export default { title: 'Pages/One family', component: Issue, ...of('query', SQL) }

const API = 'GET /_lookout/api'
const ENTRIES = `${API}/entries/:type`
const SERIES = `${API}/series/:type`
const heading = (canvas) => canvas.getByRole('heading', { level: 1 })
const tile = (canvas, label) => canvas.getAllByText(label, { selector: '.lk-th' }).find((el) => el.nextElementSibling).nextElementSibling

export const Default = {
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent(SQL))
    await expect(document.title).toBe(`${SQL} · Queries · Lookout`)
    await expect(await canvas.findByRole('slider', { name: 'Time: read the values' })).toBeVisible()
    await expect(canvas.getByRole('heading', { name: 'Called from' })).toBeVisible()
    await expect(canvas.getByRole('heading', { name: 'Durations' })).toBeVisible()
    // The address and every request carry the short id, never the SQL.
    await expect(requests.every((r) => !JSON.stringify(r.query).includes('SELECT'))).toBe(true)
  },
}
export const AnException = {
  ...of('exception', FINGERPRINT),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('case open')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'Case →' })).toBeVisible()
    await expect(await canvas.findByText('order 4897 is missing')).toBeVisible()
    await expect(canvas.getByText(/connection closed before the answer/)).toBeVisible()
    await userEvent.click(canvas.getByRole('link', { name: 'Open where it happened →' }))
  },
}
/** Resolved, or never made into a case at all: the page does not depend on it. */
export const CaseClosed = {
  ...of('exception', FINGERPRINT),
  parameters: { ...of('exception', FINGERPRINT).parameters, api: { [`${API}/cases/:id`]: () => ok({ data: { id: 'x', status: 'resolved' } }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('case resolved')).toBeVisible()
  },
}
export const NoCase = {
  ...of('exception', FINGERPRINT),
  parameters: { ...of('exception', FINGERPRINT).parameters, api: { [`${API}/cases/:id`]: () => fail(404, 'No such case.') } },
  async play({ canvas }) {
    await expect(await canvas.findByText('order 4897 is missing')).toBeVisible()
    await expect(canvas.queryByRole('link', { name: 'Case →' })).toBeNull()
    await expect(canvas.queryByRole('alert')).toBeNull()
  },
}
/** The earlier links name the family by its key. */
export const OldLink = {
  args: { type: 'request', id: '' },
  parameters: { route: '/issues/request?key=posts.index' },
  async play({ canvas }) {
    await expect(heading(canvas)).toHaveTextContent('posts.index')
    await expect(requests.find((r) => r.path.includes('/series/')).query.family).toBe(familyId('request', 'posts.index'))
  },
}
export const NoneChosen = {
  args: { type: 'request', id: '' },
  parameters: { route: '/issues/request' },
  async play({ canvas }) {
    await expect(heading(canvas)).toHaveTextContent('No family chosen')
    await expect(requests).toHaveLength(0)
  },
}
export const Gone = {
  args: { type: 'weather', id: '0000000000000000' },
  parameters: { route: '/issues/weather/0000000000000000' },
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('No such weather'))
    await expect(canvas.getByText(/may have been pruned/)).toBeVisible()
  },
}
const NONE = { p50_us: null, p90_us: null, p95_us: null, p99_us: null }
/** Measured before histograms were kept: the percentiles are of what is loaded, and say so. */
export const NoHistograms = {
  parameters: {
    api: {
      [SERIES]: ({ params, query }) => {
        const s = series(params.type, query)
        return ok({ ...s, histogram: {}, percentiles: NONE, data: s.data.map((p) => ({ ...p, ...NONE })) })
      },
    },
  },
  async play({ canvas }) {
    await waitFor(() => expect(tile(canvas, 'p50')).not.toHaveTextContent('Loading'))
    await expect((await canvas.findAllByText('of 4 loaded')).length).toBe(4)
    await expect(canvas.getByText(/4 stored occurrences/)).toBeVisible()
  },
}
/** Counted, but nothing of it kept, all in one bucket. */
export const NothingKept = {
  ...of('job', 'ResizeImage'),
  parameters: {
    ...of('job', 'ResizeImage').parameters,
    api: {
      [ENTRIES]: () => ok({ data: [], next: null }),
      [SERIES]: ({ params, query }) => {
        const s = series(params.type, query)
        return ok({ ...s, data: s.data.slice(-1).map((p) => ({ ...p, count: 0, sum_us: 0, max_us: 0, ...NONE })), forecast: [], histogram: {}, percentiles: NONE })
      },
    },
  },
  async play({ canvas }) {
    await expect(await canvas.findByText('No occurrences kept.')).toBeVisible()
    await expect(await canvas.findAllByText('no durations')).toHaveLength(4)
    await expect(tile(canvas, 'Average')).toHaveTextContent('—')
    await expect(canvas.queryByRole('heading', { name: 'Durations' })).toBeNull()
  },
}
export const OlderOnes = {
  parameters: {
    api: {
      [ENTRIES]: ({ query }) => {
        const [first, second] = entries('query')
        return ok(query.before ? { data: [{ ...second, id: 'old' }], next: null } : { data: [first], next: { before: before(500) } })
      },
    },
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: 'Load older' }))
    await expect(await canvas.findByText('2 loaded, newest first')).toBeVisible()
  },
}
export const AnotherWindow = {
  async play({ canvas }) {
    await canvas.findByRole('slider', { name: 'Time: read the values' })
    current.router.replace({ query: { range: '7d' } })
    await expect(await canvas.findByText('in the last 7d')).toBeVisible()
    await expect(await canvas.findByText(/^1 h buckets/)).toBeVisible()
    // One that is over has nothing ahead of it to forecast.
    current.router.replace({ query: { range: 'custom', from: '2026-03-02', to: '2026-03-04' } })
    await waitFor(() => expect(requests.findLast((r) => r.path.includes('/series/')).query.forecast).toBe('0'))
  },
}
let state = 'open'
export const Live = {
  ...of('exception', FINGERPRINT),
  beforeEach: () => void (state = 'open'),
  parameters: { ...of('exception', FINGERPRINT).parameters, live: true, api: { [`${API}/cases/:id`]: () => ok({ data: { id: 'x', status: state } }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('case open')).toBeVisible()
    state = 'resolved'
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await expect(await canvas.findByText('case resolved')).toBeVisible()
  },
}
export const FilteringByTag = {
  async play({ canvas, userEvent }) {
    await userEvent.type(await canvas.findByRole('searchbox'), 'slow')
    await expect(within(canvas.getByRole('table')).getAllByRole('row')).toHaveLength(1 + entries('query').filter((e) => e.tags.includes('slow')).length)
  },
}
export const Loading = {
  parameters: { api: { [`${API}/families/:type/:id`]: never, [SERIES]: never, [ENTRIES]: never } },
  async play({ canvas }) {
    await expect(heading(canvas)).toHaveTextContent('Loading…')
  },
}
export const NumbersLoading = { parameters: { api: { [SERIES]: never } } }
export const Failed = {
  ...outage(`${API}/families/:type/:id`, SERIES, ENTRIES),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not look this up.')).toBeVisible()
    await expect(heading(canvas)).toHaveTextContent('Could not load this')
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await waitFor(() => expect(heading(canvas)).toHaveTextContent(SQL))
    // The other two failed on their own, and are asked for again on their own.
    for (const button of await canvas.findAllByRole('button', { name: 'Try again' })) await userEvent.click(button)
    await expect(await canvas.findByRole('slider', { name: 'Time: read the values' })).toBeVisible()
    await waitFor(() => expect(canvas.queryByRole('alert')).toBeNull())
  },
}
export const Phone = { ...of('exception', FINGERPRINT), globals: { viewport: { value: 'mobile1' } } }
