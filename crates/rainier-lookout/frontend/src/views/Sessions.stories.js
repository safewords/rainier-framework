import { expect, waitFor } from 'storybook/test'
import { never, ok, requests } from '../../.storybook/kit/mockApi.js'
import Sessions from './Sessions.vue'
import { pageView, replay, summary } from '../test/fixtures/batches.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** Who was here: page views and replays, grouped by the visit they belong to. */
export default { title: 'Pages/Sessions', component: Sessions, parameters: { page: true, route: '/sessions' } }

const GET = 'GET /_lookout/api/batches'
const view = (fields) => summary({ ...pageView(), ...fields })
const answer = (pages, replays = []) => ({ [GET]: ({ query }) => ok({ data: query.kind === 'page' ? pages : replays, next: null }) })

export const Default = {
  async play({ canvas, userEvent }) {
    const session = await canvas.findByRole('link')
    await expect(session).toHaveTextContent('user 42')
    await expect(session).toHaveTextContent('1 page view')
    await expect(session).toHaveTextContent('profile:ada')
    await expect(session).toHaveTextContent('replay')
    await userEvent.click(session)
    await expect(where().name).toBe('session')
  },
}
/** Newest visit first. A page seen twice is named once, and a visitor who signed in as somebody else is both. */
export const Several = {
  parameters: {
    api: answer(
      [
        view({ id: 'a1', user_id: null, has_exception: false, tags: ['page', 'session:aaaa'], started_at: before(9000) }),
        view({ id: 'b2', user_id: '77', summary: 'page /chats', tags: ['page', 'session:bbbb', 'team:blue'], started_at: before(100) }),
        view({ id: 'b1', user_id: '42', has_exception: false, tags: ['page', 'session:bbbb'], started_at: before(400) }),
        view({ id: 'b0', user_id: '42', has_exception: false, tags: ['page', 'session:bbbb'], started_at: before(500) }),
        // Recorded before page views carried their session: not a visit anybody can open.
        view({ id: 'c1', tags: ['page'] }),
      ],
      [summary(replay('slow', { id: 'a2', tags: ['replay', 'session:aaaa'], started_at: before(8000) }))],
    ),
  },
  async play({ canvas }) {
    const [newest, oldest, ...more] = await canvas.findAllByRole('link')
    await expect(more).toHaveLength(0)
    await expect(newest).toHaveTextContent('user 77, 42')
    await expect(newest).toHaveTextContent('/chats → /feed')
    await expect(newest).toHaveTextContent('3 page views')
    await expect(newest).toHaveTextContent('6m 40s')
    await expect(oldest).toHaveTextContent('anonymous')
  },
}
export const OneUser = {
  async play({ canvas, userEvent }) {
    const box = canvas.getByRole('searchbox', { name: 'User id' })
    await canvas.findByRole('link')
    await userEvent.type(box, '99')
    await expect(await canvas.findByText('No sessions of user 99.')).toBeVisible()
    // One question for what was typed, not one for each key.
    await expect(requests.filter((r) => r.query.user === '9')).toHaveLength(0)
    await expect(where().query.user).toBe('99')
    // Back, and the box says so too.
    current.router.replace('/sessions?user=42')
    await waitFor(() => expect(box).toHaveValue('42'))
    await userEvent.clear(box)
    await waitFor(() => expect(where().query).not.toHaveProperty('user'))
    await expect(await canvas.findByRole('link')).toBeVisible()
  },
}
export const Empty = {
  parameters: { api: answer([]) },
  async play({ canvas }) {
    await expect(await canvas.findByText(/No sessions yet/)).toBeVisible()
  },
}
export const Loading = { parameters: { api: { [GET]: never } } }
export const Failed = {
  ...outage(GET),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the sessions.')).toBeVisible()
    await expect(canvas.queryByText(/No sessions yet/)).toBeNull()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('link')).toBeVisible()
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
