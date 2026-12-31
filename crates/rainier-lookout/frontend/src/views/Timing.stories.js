import { expect, waitFor, within } from 'storybook/test'
import { never, ok, requests } from '../../.storybook/kit/mockApi.js'
import Timing from './Timing.vue'
import { aggregates, series } from '../test/fixtures/numbers.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** Every route, or every job class: how often, how long, and where the time went. */
export default { title: 'Pages/Requests and jobs', component: Timing, args: { type: 'request' }, parameters: { page: true, route: '/requests' } }

const API = 'GET /_lookout/api'
const SERIES = `${API}/series/:type`
const AGGREGATES = `${API}/aggregates/:type`
const tile = (canvas, label) => canvas.getAllByText(label, { selector: '.lk-th' }).find((el) => el.nextElementSibling).nextElementSibling
const table = async (canvas, name) => within(await canvas.findByRole('table', { name }))
const loaded = (canvas, name = 'Requests') => canvas.findByRole('slider', { name: `${name}: read the values` })
const names = (rows) => rows.getAllByRole('row').slice(1).map((row) => within(row).getByRole('link').textContent.trim())

export const Default = {
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    // By its part of the time spent, not by how often it ran.
    await expect(names(await table(canvas, 'Requests'))).toEqual(['posts.index', 'orders.store', 'health'])
    await expect(canvas.getByText('Every route')).toBeVisible()
    await expect(tile(canvas, 'p99')).toHaveTextContent(/ms|s$/)
    const part = canvas.getAllByRole('row')[1].textContent.match(/\d+(\.\d)?%/)[0]
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Filter Requests' }), part)
    await expect(names(await table(canvas, 'Requests'))).toContain('posts.index')
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Filter Requests' }), ' health')
    await expect(canvas.getByText('Nothing matches that filter.')).toBeVisible()
  },
}
export const Jobs = {
  args: { type: 'job' },
  parameters: { route: '/jobs' },
  async play({ canvas, userEvent }) {
    await loaded(canvas, 'Runs')
    const rows = await table(canvas, 'Jobs')
    // Queueing a job is not running it.
    await expect(names(rows)).toEqual(['SendDigest', 'ResizeImage'])
    await waitFor(() => expect(tile(canvas, 'Runs')).toHaveTextContent('320'))
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Include dispatches' }))
    await expect(where().query.dispatches).toBe('1')
    await waitFor(() => expect(names(rows)).toContain('dispatch:SendDigest'))
    await expect(tile(canvas, 'Runs')).not.toHaveTextContent(/^320$/)
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Include dispatches' }))
    await expect(where().query.dispatches).toBeUndefined()
  },
}
/** More routes than one answer carries: it says that these are only the busiest. */
export const Busiest = {
  parameters: {
    api: {
      [AGGREGATES]: () => {
        const [first] = aggregates('request')
        return ok({ data: Array.from({ length: 100 }, (_, i) => ({ ...first, key: `posts.${i}`, count: 1000 - i })) })
      },
    },
  },
  async play({ canvas }) {
    await expect(await canvas.findByText('The 100 busiest routes')).toBeVisible()
    await expect(canvas.getAllByTitle('Only the 50 busiest carry a trend').length).toBe(100)
  },
}
const silent = ({ params, query }) => {
  const s = series(params.type, query)
  const none = { p50_us: null, p90_us: null, p95_us: null, p99_us: null }
  return ok({ ...s, data: s.data.map((p) => ({ ...p, count: 0, sum_us: 0, max_us: 0, average_us: 0, ...none })), forecast: [], keys: {}, histogram: {}, percentiles: none })
}
export const NothingYet = {
  parameters: { api: { [SERIES]: silent, [AGGREGATES]: () => ok({ data: [] }), [`${API}/batches`]: () => ok({ data: [], next: null }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing in the last 24h.')).toBeVisible()
    await expect(canvas.getByText('No requests recorded.')).toBeVisible()
    await expect(tile(canvas, 'Avg')).toHaveTextContent('—')
    await expect(tile(canvas, 'p95')).toHaveTextContent('—')
  },
}
/** A range that is over: there is nothing ahead of it to forecast. */
export const PastRange = {
  parameters: { route: '/requests?range=custom&from=2026-03-02&to=2026-03-04' },
  async play({ canvas }) {
    await loaded(canvas)
    await expect(requests.find((r) => r.path.includes('/series/')).query.forecast).toBe('0')
    await expect(canvas.getByText(/over Mar 2 – Mar 4/)).toBeVisible()
  },
}
export const AnotherWindow = {
  async play({ canvas }) {
    await loaded(canvas)
    current.router.replace('/requests?range=1h')
    await expect(await canvas.findByText('in the last 1h')).toBeVisible()
    await waitFor(() => expect(requests.findLast((r) => r.path.includes('/series/')).query.period).toBe('60'))
    await loaded(canvas)
  },
}
export const Loading = { parameters: { api: { [SERIES]: never } } }
export const Failed = {
  ...outage(SERIES),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the requests.')).toBeVisible()
    await expect(canvas.queryByText('Throughput')).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await loaded(canvas)).toBeVisible()
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
