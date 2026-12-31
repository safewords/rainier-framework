import { expect, waitFor } from 'storybook/test'
import { never, ok, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import Batches from './Batches.vue'
import { failedRequest, slowRequest, summary } from '../test/fixtures/batches.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** Everything kept of one kind of work, newest first. The address holds the filters, so a link shares them. */
export default { title: 'Pages/Recorded work', component: Batches, parameters: { page: true, route: '/batches?kind=request' } }

const GET = 'GET /_lookout/api/batches'
const last = () => requests.at(-1).query

export const Default = {
  async play({ canvas }) {
    await expect(canvas.getByRole('heading', { level: 1 })).toHaveTextContent('Requests')
    await expect(await canvas.findByRole('link', { name: /GET \/posts 200/ })).toHaveAttribute('href', '/requests/0193a001-slow-request')
    await expect(canvas.getByRole('link', { name: 'Requests' })).toHaveAttribute('aria-current', 'page')
    await expect(canvas.getByRole('link', { name: 'Jobs' })).not.toHaveAttribute('aria-current')
    await expect(canvas.queryByRole('button', { name: 'Reset' })).toBeNull()
  },
}
export const Filtering = {
  async play({ canvas, userEvent }) {
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Search' }), ' orders {Enter}')
    await waitFor(() => expect(last().q).toBe('orders'))
    await waitFor(() => expect(canvas.queryByRole('link', { name: /GET \/posts/ })).toBeNull())
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Exceptions' }))
    await userEvent.selectOptions(canvas.getByRole('combobox', { name: 'Has an entry of type' }), 'query')
    await userEvent.type(canvas.getByRole('searchbox', { name: 'User id' }), '42')
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Tag' }), 'n+1')
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Slow' }))
    await expect(where().query).toEqual({ kind: 'request', q: 'orders', exception: '1', type: 'query', user: '42', tag: 'n+1', slow: '1' })
    await userEvent.click(canvas.getByRole('button', { name: 'Reset' }))
    await expect(where().query).toEqual({ kind: 'request' })
    await expect(canvas.getByRole('searchbox', { name: 'Search' })).toHaveValue('')
    await expect(canvas.getByRole('checkbox', { name: 'Exceptions' })).not.toBeChecked()
  },
}
/** A link from elsewhere: the form says what it asked for. */
export const FromALink = {
  parameters: { route: '/batches?user=42&slow=1' },
  async play({ canvas }) {
    await expect(canvas.getByRole('searchbox', { name: 'User id' })).toHaveValue('42')
    await expect(canvas.getByRole('checkbox', { name: 'Slow' })).toBeChecked()
    await expect(await canvas.findByRole('link', { name: /GET \/posts 200/ })).toBeVisible()
  },
}
/** One trace is a filter with no box of its own, so it says that it is on, and how to leave it. */
export const OneTrace = {
  parameters: { route: '/batches?kind=request&trace=trace-0193a001-slow-request' },
  async play({ canvas, userEvent }) {
    await expect(canvas.getByText('trace-0193a001-slow-request')).toBeVisible()
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Route name' }), 'posts.index{Enter}')
    await expect(where().query).toMatchObject({ trace: 'trace-0193a001-slow-request', route: 'posts.index' })
    await userEvent.click(canvas.getByRole('button', { name: 'Any trace' }))
    await expect(where().query).toEqual({ kind: 'request', route: 'posts.index' })
  },
}
export const NothingMatches = {
  parameters: { route: '/batches?kind=request&q=nowhere' },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing matches those filters.')).toBeVisible()
  },
}
export const Empty = {
  parameters: { route: '/batches?kind=scheduled_task' },
  async play({ canvas }) {
    await expect(canvas.getByRole('heading', { level: 1 })).toHaveTextContent('Scheduled')
    await expect(await canvas.findByText('Nothing recorded yet.')).toBeVisible()
  },
}
/** A kind this version does not know. */
export const UnknownKind = {
  parameters: { route: '/batches?kind=ritual' },
  async play({ canvas }) {
    await expect(canvas.getByRole('heading', { level: 1 })).toHaveTextContent('Recorded work')
  },
}
export const Loading = { parameters: { api: { [GET]: never } } }
export const Failed = {
  ...outage(GET),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the requests.')).toBeVisible()
    await expect(canvas.queryByText('Nothing recorded yet.')).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('link', { name: /GET \/posts 200/ })).toBeVisible()
  },
}

const older = { ...summary(failedRequest()), id: 'older', summary: 'GET /old 200', started_at: before(9000) }
export const OlderOnes = {
  parameters: {
    api: { [GET]: ({ query }) => ok(query.before ? { data: [older], next: null } : { data: [summary(slowRequest())], next: { before: before(8000) } }) },
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: 'Load older' }))
    await expect(await canvas.findByRole('link', { name: /GET \/old 200/ })).toBeVisible()
    await expect(canvas.getByRole('link', { name: /GET \/posts 200/ })).toBeVisible()
    await expect(canvas.queryByRole('button', { name: 'Load older' })).toBeNull()
  },
}
let newer = []
/** With Live on, what is new joins the top by itself. */
export const Live = {
  parameters: { live: true, api: { [GET]: () => ok({ data: [...newer, summary(slowRequest())], next: null }) } },
  async play({ canvas }) {
    newer = []
    await canvas.findByRole('link', { name: /GET \/posts 200/ })
    newer = [summary({ ...failedRequest(), started_at: before(1) })]
    sockets.at(-1).receive(newer[0], 'batch')
    await expect(await canvas.findByRole('link', { name: /POST \/orders 500/ }, { timeout: 4000 })).toBeVisible()
  },
}
/** The answer for the filter before arrives last, and is not shown. */
export const SlowAnswer = {
  parameters: {
    api: {
      [GET]: async ({ query }) => {
        if (!query.q) await new Promise((resolve) => setTimeout(resolve, 400))
        return ok({ data: query.q ? [summary(failedRequest())] : [summary(slowRequest())], next: null })
      },
    },
  },
  async play({ canvas }) {
    await current.router.replace('/batches?kind=request&q=orders')
    await expect(await canvas.findByRole('link', { name: /POST \/orders 500/ })).toBeVisible()
    await new Promise((resolve) => setTimeout(resolve, 500))
    await expect(canvas.queryByRole('link', { name: /GET \/posts/ })).toBeNull()
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
