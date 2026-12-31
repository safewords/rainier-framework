import { expect } from 'storybook/test'
import { never, ok, raw } from '../../.storybook/kit/mockApi.js'
import Session from './Session.vue'
import { SESSION, VIEW, all, batch, browserCall, pageView, replay, slowRequest, summary } from '../test/fixtures/batches.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'

/** One visit from start to end: what was opened, what broke, what the server was asked. */
export default { title: 'Pages/Session', component: Session, args: { id: SESSION }, parameters: { page: true, route: `/sessions/${SESSION}` } }

const LIST = 'GET /_lookout/api/batches'
const ONE = 'GET /_lookout/api/batches/:id'
const tags = ['browser', `session:${SESSION}`]
const answer = (...batches) => ({
  [LIST]: () => ok({ data: batches.map(summary), next: null }),
  [ONE]: ({ params }) => ok({ data: batches.concat(all()).find((b) => b.id === params.id) }),
})
const rows = async (canvas) => {
  await canvas.findByRole('heading', { name: 'Timeline' })
  return canvas.getAllByRole('listitem').map((li) => li.textContent.trim())
}

export const Default = {
  async play({ canvas }) {
    const [page, route, error, , call] = await rows(canvas)
    await expect(page).toMatch(/^\+0µs.*\/feed/)
    await expect(route).toContain('/feed')
    await expect(error).toContain('TypeError: x is undefined')
    await expect(error).toContain('app.js:3')
    await expect(call).toContain('1.41s in the browser')
    await expect(canvas.getByRole('link', { name: '42' })).toHaveAttribute('href', expect.stringContaining('user=42'))
  },
}
/** The server's side beside the browser's, and a request no script reported (a form, a download). */
export const WithTheServer = {
  parameters: {
    api: answer(
      { ...slowRequest(), tags },
      { ...browserCall(), has_slow: true },
      { ...browserCall(), id: 'failed-call', trace_id: 'other', status: 500, started_at: before(80) },
      batch({ id: 'form', summary: 'POST /avatar 302', status: 302, method: 'POST', duration_us: 40_000, user_id: '77', tags, started_at: before(70) }),
      batch({ id: 'job', kind: 'job', summary: 'SendDigest', tags, started_at: before(60) }),
    ),
  },
  async play({ canvas }) {
    const listed = await rows(canvas)
    await expect(listed).toHaveLength(3)
    await expect(canvas.getByRole('link', { name: '1.24s on the server' })).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'POST /avatar 302' })).toBeVisible()
    await expect(canvas.getByText(/^Users/)).toHaveTextContent('Users 42, 77, from')
  },
}
/** Page views written by another version of the script carry less, and still have their row. */
export const LittleKnown = {
  parameters: {
    api: answer(
      { ...pageView(), id: 'bare', user_id: null, entries: [] },
      { ...pageView(), id: 'odd', user_id: null, entries: [{ ...pageView().entries[0], content: { activity: { navigations: [{ to: '/a' }], errors: [{ message: 'Script error.' }] } } }] },
    ),
  },
  async play({ canvas }) {
    await expect(await rows(canvas)).toHaveLength(4)
    await expect(canvas.getByText('Script error.')).toBeVisible()
  },
}
/** One page view that cannot be opened does not take the rest down. */
export const PartlyLoaded = {
  parameters: { api: { ...answer(pageView(), browserCall()), [ONE]: () => raw(500, '') } },
  async play({ canvas }) {
    await expect(await canvas.findByText(/could not be loaded in full/)).toBeVisible()
    await expect(await rows(canvas)).toHaveLength(2)
  },
}
export const OnlyReplays = {
  parameters: { api: answer(replay('slow', { id: 'later' }), replay('failed', { started_at: before(400) })) },
  async play({ canvas }) {
    await expect(await canvas.findByText(/Only the replay/)).toBeVisible()
    await expect(await canvas.findByRole('heading', { name: 'Replay of the session' })).toBeVisible()
  },
}
export const VeryLong = {
  parameters: { api: answer(...Array.from({ length: 200 }, (_, i) => ({ ...browserCall(), id: `call-${i}`, started_at: before(9000 - i * 40), tags: [...tags, `pageview:${VIEW}`] }))) },
  async play({ canvas }) {
    await expect(await canvas.findByText(/its latest 200 page views and calls/)).toBeVisible()
  },
}
export const Empty = {
  parameters: { api: answer() },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing recorded for this session.')).toBeVisible()
  },
}
export const Loading = { parameters: { api: { [LIST]: never } } }
export const Failed = {
  ...outage(LIST),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load this session.')).toBeVisible()
    await expect(canvas.queryByText('Nothing recorded for this session.')).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await rows(canvas)).not.toHaveLength(0)
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
