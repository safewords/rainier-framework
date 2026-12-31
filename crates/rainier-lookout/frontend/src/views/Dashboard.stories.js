import { expect, waitFor } from 'storybook/test'
import { never, ok, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import Dashboard from './Dashboard.vue'
import { insights, series as numbers } from '../test/fixtures/numbers.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** The first page: what was slowest, what failed most, and what changed, over the header's window. */
export default { title: 'Pages/Dashboard', component: Dashboard, parameters: { page: true } }

const API = 'GET /_lookout/api'
const tile = (canvas, label) => canvas.getByText(label, { selector: '.lk-th' }).nextElementSibling
const loaded = async (canvas) => expect(await canvas.findByRole('slider', { name: 'Requests: read the values' })).toBeVisible()
const asked = (part) => requests.filter((r) => r.path.includes(part))

export const Default = {
  async play({ canvas }) {
    await loaded(canvas)
    await expect(tile(canvas, 'Requests')).toHaveTextContent(/^\d\d,\d\d\d$/)
    await expect(canvas.getByRole('link', { name: 'Requests → for posts.index' })).toBeVisible()
    await expect(canvas.getByRole('link', { name: /Internal: order N is missing is new \(14 in the last 60 min\)/ })).toHaveAttribute('href', expect.stringMatching(/^\/issues\/exception\/[0-9a-f]{16}$/))
  },
}
export const Loading = {
  parameters: { api: { [`${API}/series/:type`]: never, [`${API}/insights`]: never } },
  async play({ canvas }) {
    await expect(canvas.getAllByText('Loading').length).toBeGreaterThan(5)
  },
}
/** Nothing came back. That is not the same as nothing having happened, so no tile says 0. */
export const Failed = {
  ...outage(`${API}/series/:type`, `${API}/insights`),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load these numbers.')).toBeVisible()
    await expect(canvas.queryByText('Requests', { selector: '.lk-th' })).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await loaded(canvas)
    await expect(canvas.queryByRole('alert')).toBeNull()
  },
}
export const InsightsFailed = {
  ...outage(`${API}/insights`),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the insights.')).toBeVisible()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('link', { name: /is new \(14 in the last 60 min\)/ })).toBeVisible()
  },
}
const silent = (series) => ({ ...series, data: series.data.map((p) => ({ ...p, count: 0, sum_us: 0, max_us: 0, average_us: 0, p90_us: null, p95_us: null, p99_us: null })), forecast: [] })
export const NothingYet = {
  parameters: {
    api: {
      [`${API}/series/:type`]: ({ params, query }) => ok(silent(numbers(params.type, query))),
      [`${API}/aggregates/:type`]: () => ok({ data: [] }),
      [`${API}/batches`]: () => ok({ data: [], next: null }),
      [`${API}/insights`]: () => ok({ ...insights(), data: [] }),
    },
  },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing has changed enough to mention.')).toBeVisible()
    await waitFor(() => expect(tile(canvas, 'Avg request')).toHaveTextContent('—'))
    await expect(canvas.getByText('no requests to compare')).toBeVisible()
  },
}
export const InsightsOff = {
  parameters: { insights: { enabled: false }, api: { [`${API}/insights`]: () => ok({ data: [], enabled: false }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('Insights are off (LOOKOUT_INSIGHTS_ENABLED).')).toBeVisible()
    await expect(asked('/series/')[0].query.forecast).toBe('0')
  },
}

const settings = async ({ canvas, userEvent }) => {
  await loaded(canvas)
  const button = canvas.getByRole('button', { name: 'Insight thresholds' })
  await userEvent.click(button)
  return { button, field: (name) => canvas.getByRole('spinbutton', { name }) }
}
/** What counts as a change is the viewer's to say, in this browser. */
export const Thresholds = {
  async play(context) {
    const { canvas, userEvent } = context
    const { button, field } = await settings(context)
    await userEvent.clear(field('Window (minutes)'))
    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    // Blank is not a number: the browser says so, and nothing is asked.
    await expect(field('Window (minutes)')).toBeInvalid()
    await userEvent.type(field('Window (minutes)'), '30')
    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    await waitFor(() => expect(asked('/insights').at(-1).query.window).toBe('30'))
    await expect(button).toHaveFocus()
    await expect(canvas.getByText(/last 30 min vs the 30 before · your thresholds/)).toBeVisible()
    await expect(JSON.parse(localStorage.getItem('lookout.insights')).window).toBe(30)

    await userEvent.click(button)
    await userEvent.click(canvas.getByRole('button', { name: 'Defaults' }))
    await waitFor(() => expect(asked('/insights').at(-1).query.window).toBe('60'))
    await expect(localStorage.getItem('lookout.insights')).toBeNull()
  },
}
export const ThresholdsClosed = {
  async play(context) {
    const { canvas, canvasElement, userEvent } = context
    const { button } = await settings(context)
    await userEvent.click(canvas.getByText(/The server's own: 60 min, 5, 50%, 6 buckets/))
    await userEvent.keyboard('{Escape}')
    await userEvent.tab()
    await userEvent.tab({ shift: true })
    await expect(canvas.queryByRole('spinbutton')).toBeNull()
    await expect(button).toHaveFocus()
    await userEvent.keyboard('{Escape}{Enter}')
    await userEvent.click(canvasElement)
    await waitFor(() => expect(canvas.queryByRole('spinbutton')).toBeNull())
  },
}
/** Thresholds this browser kept. One the server would refuse is left at the server's own. */
export const RememberedThresholds = {
  beforeEach: () => localStorage.setItem('lookout.insights', JSON.stringify({ window: 90, min: 0, change: 99_999, forecast: 2.5 })),
  async play({ canvas }) {
    await loaded(canvas)
    await expect(asked('/insights')[0].query).toMatchObject({ window: '90', min: '5', change: '50', forecast: '6' })
  },
}

/** With Live on, the numbers move as the server counts, without a reload. */
export const Live = {
  parameters: { live: true },
  async play({ canvas }) {
    await loaded(canvas)
    const before = tile(canvas, 'Requests').textContent
    const [{ query }] = asked('/series/request')
    const now = Math.floor(Date.now() / 600_000) * 600
    const point = { bucket_start: new Date(now * 1000).toISOString(), count: 90_000, sum_us: 9e9, max_us: 100_000, average_us: 100_000, p90_us: null, p95_us: null, p99_us: null }
    sockets.at(-1).receive({ request: { [query.period]: [point] } }, 'pulse')
    await waitFor(() => expect(tile(canvas, 'Requests').textContent).not.toBe(before))
  },
}
/** A range that is over does not move, whatever arrives, and has no forecast. */
export const PastRange = {
  parameters: { live: true, route: '/?range=custom&from=2026-03-02&to=2026-03-04' },
  async play({ canvas }) {
    await loaded(canvas)
    await expect(asked('/series/request')[0].query.forecast).toBe('0')
    const before = tile(canvas, 'Requests').textContent
    sockets.at(-1).receive({ request: { 600: [{ bucket_start: '2026-03-04T23:50:00.000Z', count: 90_000 }] } }, 'pulse')
    await expect(tile(canvas, 'Requests')).toHaveTextContent(before)
  },
}
/** Choosing another window empties the page first: old numbers do not stand under a new heading. */
export const AnotherWindow = {
  async play({ canvas }) {
    await loaded(canvas)
    current.router.replace('/?range=7d')
    await expect((await canvas.findAllByText('Loading')).length).toBeGreaterThan(5)
    await expect((await canvas.findAllByText('in the last 7d')).length).toBeGreaterThan(0)
    await waitFor(() => expect(asked('/series/request').at(-1).query.period).toBe('3600'))
    await expect(where().query.range).toBe('7d')
    await loaded(canvas)
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
