import { expect, waitFor } from 'storybook/test'
import { fail, never, ok, requests } from '../../.storybook/kit/mockApi.js'
import PageView from './PageView.vue'
import { batch, browserCall, entry, pageView, summary } from '../test/fixtures/batches.js'

/** A page view in a visitor's browser: its load, its route changes, its errors, and the API calls it made. */
export default { title: 'Work/Page view', component: PageView, args: { batch: pageView() } }

export const Default = {
  async play({ canvas }) {
    await expect(await canvas.findByRole('link', { name: /api \/posts 200/ })).toHaveAttribute('href', '/api-calls/0193a005-browser-call')
    await expect(canvas.getByRole('link', { name: 'Its session →' })).toBeVisible()
    await expect(canvas.getByText(/2 times the page froze/)).toBeVisible()
    await expect(await canvas.findByRole('heading', { name: 'Replay of this page view' })).toBeVisible()
  },
}
const sparse = batch({ id: 'p2', kind: 'page', summary: 'page /feed', host: 'https://app.example.com/feed' }, [
  entry('custom', 'page /feed', 0, null, {
    content: {
      page: { vitals: { cls: 0 } },
      device: { platform: 'Linux', connection: { type: 'wifi' } },
      activity: { load: { ttfb: 80 }, errors: [{ message: 'Script error.' }, { message: 'ResizeObserver loop', source: 'https://app.example.com/a.js', line: 3 }, { message: 'Failed', source: 'https://app.example.com/b.js' }], long_tasks: { count: 1, total: 60 }, navigations: [{ to: '/chats' }] },
    },
  }),
])
/** An error the browser gave no time for says nothing about when. */
export const LittleKnown = {
  args: { batch: sparse },
  async play({ canvas }) {
    await expect(canvas.queryByText(/after the page opened/)).toBeNull()
    await expect(canvas.getByText(/1 time the page froze/)).toBeVisible()
    await expect(await canvas.findByText(/^None reported/)).toBeVisible()
  },
}
export const NothingRecorded = { args: { batch: batch({ id: 'p3', kind: 'page', summary: 'page /feed', host: 'https://app.example.com/feed' }) } }
export const LoadingCalls = { parameters: { api: { 'GET /_lookout/api/batches': never } } }
/** Recorded in several pieces, which play in the order they were made. */
export const SeveralReplays = {
  parameters: {
    api: {
      'GET /_lookout/api/batches': () => ok({ data: ['2', '1'].map((n) => ({ ...summary(browserCall()), id: `piece-${n}`, tags: ['replay'], started_at: `2026-01-01T00:00:0${n}Z` })), next: null }),
      'GET /_lookout/api/batches/:id': never,
    },
  },
  async play({ canvas }) {
    await canvas.findByRole('heading', { name: 'Replay of this page view' })
    await waitFor(() => expect(requests.filter((r) => r.path.includes('/batches/piece-')).map((r) => r.path.at(-1))).toEqual(['1', '2']))
  },
}
let broken = true
export const CallsFailed = {
  parameters: { api: { 'GET /_lookout/api/batches': () => (broken ? fail(500) : ok({ data: [summary(browserCall())], next: null })) } },
  async play({ canvas, userEvent }) {
    broken = true
    await expect(await canvas.findByRole('alert')).toHaveTextContent('Could not load the API calls.')
    broken = false
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('link', { name: /api \/posts/ })).toBeVisible()
  },
}
