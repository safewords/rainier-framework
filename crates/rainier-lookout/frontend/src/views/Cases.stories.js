import { expect, waitFor } from 'storybook/test'
import { never, ok, raw, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import Cases from './Cases.vue'
import { cases, kase } from '../test/fixtures/cases.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** Every distinct failure, once, with how often it happened and to whom. */
export default { title: 'Pages/Cases', component: Cases, parameters: { page: true, route: '/cases' } }

const LIST = 'GET /_lookout/api/cases'
const ONE = 'POST /_lookout/api/cases/:id'
const [open, critical] = cases()
const many = Array.from({ length: 3 }, (_, i) => kase({ key: `k${i}`, title: `Internal: failure ${i}` }))
const after = (id, { action }) => ok({ data: { ...many.concat(cases()).find((c) => c.id === id), status: action === 'resolve' ? 'resolved' : 'ignored' } })
const status = (canvas, name) => canvas.getByRole('button', { name: new RegExp(`^${name}`) })

export const Default = {
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByRole('link', { name: /order N is missing/ })).toBeVisible()
    await expect(status(canvas, 'Open')).toHaveAttribute('aria-pressed', 'true')
    await expect(status(canvas, 'Open')).toHaveTextContent('2')
    await userEvent.click(status(canvas, 'All'))
    await expect(where().query.status).toBe('all')
    await expect(await canvas.findByRole('link', { name: /post N does not exist/ })).toBeVisible()
    await userEvent.click(status(canvas, 'Resolved'))
    await expect(canvas.queryByRole('link', { name: /order N is missing/ })).toBeNull()
    await userEvent.click(status(canvas, 'Open'))
    await expect(where().query).toEqual({})
  },
}
export const Filtering = {
  async play({ canvas, userEvent }) {
    const box = canvas.getByRole('searchbox', { name: 'Search cases' })
    await canvas.findByRole('link', { name: /order N is missing/ })
    await userEvent.type(box, 'mail')
    await waitFor(() => expect(canvas.queryByRole('link', { name: /order N is missing/ })).toBeNull())
    await expect(await canvas.findByRole('link', { name: /mail server did not answer/ })).toBeVisible()
    await expect(requests.filter((r) => r.query.q === 'm')).toHaveLength(0)
    await userEvent.selectOptions(canvas.getByRole('combobox', { name: 'Minimum severity' }), 'high')
    await waitFor(() => expect(requests.at(-1).query).toMatchObject({ q: 'mail', severity: 'high' }))
    await expect(where().query).toEqual({ q: 'mail', severity: 'high' })
    await userEvent.selectOptions(canvas.getByRole('combobox', { name: 'Minimum severity' }), 'Any severity')
    // Back to the page before: the box says what is listed.
    await current.router.replace('/cases')
    await waitFor(() => expect(box).toHaveValue(''))
    // An emptied box leaves nothing in the address.
    await userEvent.type(box, 'x')
    await waitFor(() => expect(where().query).toEqual({ q: 'x' }))
    await userEvent.clear(box)
    await waitFor(() => expect(where().query).toEqual({}))
  },
}
export const ResolveSeveral = {
  parameters: { api: { [LIST]: () => ok({ data: many, next: null }), [ONE]: ({ params, body }) => after(params.id, body) } },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('checkbox', { name: 'Select Internal: failure 0' }))
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Select Internal: failure 1' }))
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Select Internal: failure 1' }))
    await expect(canvas.getByRole('checkbox', { name: '1 selected' })).not.toBeChecked()
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve selected' }))
    await waitFor(() => expect(canvas.getByRole('status')).toHaveTextContent('Resolved 1 case.'))
    await expect(requests.find((r) => r.method === 'POST').body).toEqual({ action: 'resolve' })
  },
}
let refused = null
/** One of them cannot be changed: the others are, and that one stays selected for another try. */
export const PartlyRefused = {
  parameters: {
    api: {
      [LIST]: () => ok({ data: many, next: null }),
      [ONE]: ({ params, body }) => (params.id === refused ? raw(500, '') : after(params.id, body)),
    },
  },
  beforeEach: () => void (refused = many[1].id),
  async play({ canvas, userEvent }) {
    await canvas.findByRole('link', { name: /failure 1/ })
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Select all' }))
    await expect(canvas.getByRole('checkbox', { name: '3 selected' })).toBeChecked()
    await userEvent.click(canvas.getByRole('button', { name: 'Ignore selected' }))
    await expect(await canvas.findByText('1 case could not be changed, and is still selected.')).toBeVisible()
    await expect(canvas.getByRole('status')).toHaveTextContent('Ignored 2 cases.')
    await expect(canvas.getByRole('checkbox', { name: 'Select Internal: failure 1' })).toBeChecked()
    refused = null
    await userEvent.click(canvas.getByRole('button', { name: 'Ignore selected' }))
    await waitFor(() => expect(canvas.getByRole('status')).toHaveTextContent('Ignored 1 case.'))
    await expect(canvas.queryByRole('alert')).toBeNull()
  },
}
export const AllRefused = {
  parameters: { api: { [LIST]: () => ok({ data: many, next: null }), [ONE]: () => raw(500, '') } },
  async play({ canvas, userEvent }) {
    await canvas.findByRole('link', { name: /failure 1/ })
    await userEvent.click(canvas.getByRole('checkbox', { name: 'Select all' }))
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve selected' }))
    await expect(await canvas.findByText('3 cases could not be changed, and are still selected.')).toBeVisible()
    await userEvent.click(canvas.getByRole('checkbox', { name: '3 selected' }))
    await expect(canvas.getByRole('checkbox', { name: 'Select all' })).not.toBeChecked()
    // Nothing is selected, so the buttons do nothing.
    const before = requests.length
    canvas.getByRole('button', { name: 'Resolve selected' }).focus()
    await userEvent.keyboard('{Enter}')
    await expect(requests).toHaveLength(before)
  },
}
let listed = null
let answer = null
export const Live = {
  beforeEach: () => void ((listed = many.slice(1)), (answer = null)),
  parameters: { live: true, api: { [LIST]: () => ok({ data: listed, next: null }), [ONE]: ({ params, body }) => new Promise((resolve) => (answer = () => resolve(after(params.id, body)))) } },
  async play({ canvas }) {
    await canvas.findByRole('link', { name: /failure 1/ })
    listed = many
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await expect(await canvas.findByRole('link', { name: /failure 0/ })).toBeVisible()
  },
}
/** What happens elsewhere waits while a change is being made here. */
export const LiveWhileChanging = {
  ...Live,
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('checkbox', { name: 'Select Internal: failure 1' }))
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve selected' }))
    await waitFor(() => expect(answer).not.toBeNull())
    const asked = requests.length
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await new Promise((resolve) => setTimeout(resolve, 200))
    await expect(requests).toHaveLength(asked)
    answer()
    await waitFor(() => expect(canvas.getByRole('status')).toHaveTextContent('Resolved 1 case.'))
  },
}
export const VeryMany = {
  parameters: { api: { [LIST]: () => ok({ data: Array.from({ length: 200 }, (_, i) => kase({ key: `k${i}`, title: `Internal: failure ${i}` })), next: null }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('the first 200 only: search to narrow it')).toBeVisible()
    await expect(status(canvas, 'Open')).toHaveTextContent('200+')
  },
}
export const LongNames = {
  parameters: {
    route: '/cases?status=all',
    api: { [LIST]: () => ok({ data: [{ ...open, title: `Internal: ${'a very long message '.repeat(20)}`, sources: ['GET /a/very/long/route/that/keeps/going/and/going', 'b'] }, { ...critical, status: 'resolved', sources: [] }], next: null }) },
  },
}
export const Empty = {
  parameters: { api: { [LIST]: () => ok({ data: [], next: null }) } },
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('No open cases.')).toBeVisible()
    await userEvent.click(status(canvas, 'Ignored'))
    await expect(await canvas.findByText('No cases here.')).toBeVisible()
  },
}
export const Loading = { parameters: { api: { [LIST]: never } } }
export const Failed = {
  ...outage(LIST),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the cases.')).toBeVisible()
    await expect(canvas.queryByText('No open cases.')).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('link', { name: /order N is missing/ })).toBeVisible()
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
