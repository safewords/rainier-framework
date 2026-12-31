import { expect, waitFor, within } from 'storybook/test'
import { never, ok, raw, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import Models from './Models.vue'
import { modelChanges, models } from '../test/fixtures/numbers.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** Every model written, and for one of them each change with the request or job that made it. */
export default { title: 'Pages/Models', component: Models, parameters: { page: true, route: '/models' } }

const LIST = 'GET /_lookout/api/models'
const ONE = 'GET /_lookout/api/models/:model'
const post = { args: { model: 'Post' }, parameters: { route: '/models/Post' } }
const table = async (canvas, name) => within(await canvas.findByRole('table', { name }))

export const Default = {
  async play({ canvas, userEvent }) {
    const rows = await table(canvas, 'models')
    await expect(rows.getAllByRole('row')[1]).toHaveTextContent('Post')
    await expect(rows.getByText('1,310')).toBeVisible()
    await expect(canvas.queryByRole('table', { name: 'changes' })).toBeNull()
    await userEvent.click(rows.getByRole('link', { name: 'Post' }))
    await expect(where().params.model).toBe('Post')
  },
}
export const OneModel = {
  ...post,
  async play({ canvas }) {
    const rows = await table(canvas, 'changes')
    await expect(rows.getByText('#4897')).toBeVisible()
    await expect(rows.getByText('3 rows')).toBeVisible()
    await expect(rows.getByText('all matching')).toBeVisible()
    await expect(rows.getAllByRole('link', { name: 'trace-01…' })[0]).toHaveAttribute('href', '/batches?trace=trace-0193a001-slow-request')
    await expect(await canvas.findByText('1,310 writes in the last 24h')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'Close' })).toHaveAttribute('href', '/models')
  },
}
/** Counted, though nothing that wrote it was kept: it says why there is nothing to open. */
export const NoneKept = {
  ...post,
  parameters: { ...post.parameters, api: { [ONE]: () => ok({ data: [], next: null }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText(/nothing that made them was kept/)).toBeVisible()
  },
}
export const OlderOnes = {
  ...post,
  parameters: {
    ...post.parameters,
    api: {
      [ONE]: ({ query }) => {
        const [first, second] = modelChanges().data
        return ok(query.before ? { data: [second], next: null } : { data: [first], next: { before: before(300) } })
      },
    },
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: 'Load older' }))
    await expect(await canvas.findByText('3 rows')).toBeVisible()
    await expect(canvas.getByText('#4897')).toBeVisible()
  },
}
/** A range that ended is counted up to its end, not up to now. */
export const PastRange = {
  parameters: { route: '/models?range=custom&from=2026-03-02&to=2026-03-04' },
  async play({ canvas }) {
    await table(canvas, 'models')
    await expect(canvas.queryByText(/written in the last/)).toBeNull()
    const { since, until } = requests.find(({ path }) => path.endsWith('/models')).query
    await expect(Date.parse(until) - Date.parse(since)).toBeGreaterThan(2 * 86_400_000)
    await expect(Date.parse(until)).toBeLessThan(Date.parse('2026-03-06'))
  },
}
export const AnotherWindow = {
  async play({ canvas }) {
    await table(canvas, 'models')
    current.router.replace('/models?range=7d')
    await expect(await canvas.findByText(/written in the last 7d/)).toBeVisible()
    await waitFor(() => expect(requests.at(-1).query.period).toBe('3600'))
    await table(canvas, 'models')
  },
}
/** A refresh brings new counts and new changes without emptying the page. */
export const Live = {
  ...post,
  parameters: { ...post.parameters, live: true },
  async play({ canvas }) {
    await table(canvas, 'changes')
    const asked = requests.length
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await waitFor(() => expect(requests.length).toBe(asked + 2))
    await expect(canvas.getByText('#4897')).toBeVisible()
  },
}
export const LiveList = {
  parameters: { live: true },
  async play({ canvas }) {
    await table(canvas, 'models')
    const asked = requests.length
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await waitFor(() => expect(requests.length).toBe(asked + 1))
  },
}
export const Empty = {
  parameters: { api: { [LIST]: () => ok({ ...models(), data: [] }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('No model was written in the last 24h.')).toBeVisible()
  },
}
export const Loading = { ...post, parameters: { ...post.parameters, api: { [LIST]: never, [ONE]: never } } }
export const Failed = {
  ...outage(LIST),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the models.')).toBeVisible()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('table', { name: 'models' })).toBeVisible()
  },
}
export const ChangesFailed = {
  ...post,
  parameters: { ...post.parameters, api: { [ONE]: () => raw(500, '') } },
  async play({ canvas }) {
    await expect(await canvas.findByText('Could not load the changes to Post.')).toBeVisible()
    await expect(await canvas.findByRole('table', { name: 'models' })).toBeVisible()
  },
}
export const Phone = { ...post, globals: { viewport: { value: 'mobile1' } } }
