import { expect, waitFor, within } from 'storybook/test'
import { never, ok, raw } from '../../.storybook/kit/mockApi.js'
import BatchDetail from './BatchDetail.vue'
import { batch, browserCall, command, entry, exceptionEntry, failedRequest, job, pageView, replay, slowRequest, summary } from '../test/fixtures/batches.js'
import { handlers } from '../test/fixtures/api.js'
import { mend, outage } from '../test/outage.js'

const at = (b, kind = 'requests') => ({ args: { id: b.id }, parameters: { page: true, route: `/${kind}/${b.id}` } })

/** One request, job, page view or API call, with everything it did. */
export default { title: 'Pages/One unit of work', component: BatchDetail, ...at(slowRequest()) }

const LIST = 'GET /_lookout/api/batches'
const ONE = 'GET /_lookout/api/batches/:id'
const heading = (canvas) => canvas.getByRole('heading', { level: 1 })
const named = (canvas, name) => canvas.findByRole('heading', { name })
/** This one, and nothing else on its trace. */
const only = (b) => ({ [ONE]: () => ok({ data: b }), [LIST]: () => ok({ data: [summary(b)], next: null }) })

export const Default = {
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('GET /posts 200'))
    await expect(document.title).toBe('GET /posts 200 · Requests · Lookout')
    await expect(canvas.getByRole('link', { name: '← Requests' })).toHaveAttribute('href', '/batches?kind=request')
    await expect(canvas.getByText('Ada Moss')).toBeVisible()
    await expect(canvas.getByRole('heading', { name: 'Response body' })).toBeVisible()
    const related = within((await named(canvas, 'Related')).closest('section'))
    await expect(related.getByRole('link', { name: /SendDigest/ })).toBeVisible()
    await expect(await canvas.findByText(/1.41 ?s/)).toBeVisible()
  },
}
/** Opening an entry goes to it, below the timeline, and closing it goes back to where you were. */
export const AnEntryOpened = {
  async play({ canvas, userEvent }) {
    const row = await canvas.findByRole('button', { name: /SELECT \* FROM posts.*takes/ })
    await userEvent.click(row)
    const detail = await canvas.findByRole('region', { name: 'The opened entry' })
    await expect(detail).toHaveFocus()
    await expect(within(detail).getByRole('heading', { name: 'Called from' })).toBeVisible()
    await expect(within(detail).getByRole('link', { name: 'Every query like this →' })).toHaveAttribute('href', expect.stringMatching(/^\/issues\/query\/[0-9a-f]{16}$/))
    await userEvent.click(within(detail).getByRole('button', { name: 'Close' }))
    await expect(row).toHaveFocus()
    await expect(canvas.queryByRole('region', { name: 'The opened entry' })).toBeNull()
    // The row itself closes it too.
    await userEvent.click(row)
    await userEvent.click(row)
    await expect(canvas.queryByRole('region', { name: 'The opened entry' })).toBeNull()
  },
}
/** What failed, its case, and what the visitor's screen looked like before. */
export const AFailure = {
  ...at(failedRequest()),
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: /order 4897 is missing/ }))
    const detail = within(await canvas.findByRole('region', { name: 'The opened entry' }))
    await expect(detail.getByText('order 4897 is missing')).toBeVisible()
    await expect(detail.getByText('↳ database error')).toBeVisible()
    await expect(detail.getByRole('link', { name: 'Case →' })).toHaveAttribute('href', expect.stringMatching(/^\/cases\/[0-9a-f]{16}$/))
    await expect(await canvas.findByRole('button', { name: /Play/ })).toBeVisible()
  },
}
/** An exception nobody named and a payload the server did not keep. */
export const BareException = {
  ...at(failedRequest()),
  parameters: {
    ...at(failedRequest()).parameters,
    api: only(batch({ id: 'bare', summary: 'GET /x 500', status: 500, trace_id: null }, [exceptionEntry(1, { summary: 'it broke', family_hash: null, content: null }), entry('custom', 'mark', 2, null, { span_id: null, content: null })])),
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: /it broke/ }))
    await expect(within(await canvas.findByRole('region', { name: 'The opened entry' })).getAllByText('it broke')).toHaveLength(2)
    await userEvent.click(canvas.getByRole('button', { name: /mark/ }))
    await expect(within(canvas.getByRole('region', { name: 'The opened entry' })).queryByRole('link')).toBeNull()
  },
}
/** Signed in, but the application gives Lookout no name for a user. */
export const UserIdOnly = {
  parameters: { api: only(batch({ id: 'x', summary: 'GET /me 200', status: 200, user_id: '42', guard: 'api' }, [])) },
  async play({ canvas }) {
    await expect(await canvas.findByText('Nothing was recorded inside it.')).toBeVisible()
  },
}
export const AJob = {
  ...at(job(), 'jobs'),
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('SendDigest'))
    await expect(canvas.getByRole('link', { name: '← Jobs' })).toBeVisible()
    await expect(await named(canvas, 'Related')).toBeVisible()
  },
}
export const ACommand = { ...at(command(), 'commands') }
export const APageView = {
  ...at(pageView(), 'page-views'),
  async play({ canvas }) {
    await expect(await canvas.findByText(/TypeError: x is undefined/)).toBeVisible()
    await expect(canvas.getByRole('link', { name: '← Page views' })).toBeVisible()
  },
}
/** The browser's time and the server's, side by side. */
export const AnApiCall = {
  ...at(browserCall(), 'api-calls'),
  async play({ canvas }) {
    await expect(await named(canvas, 'The request on the server')).toBeVisible()
    await expect(canvas.getByText('1.24s on the server')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'what that page did' })).toHaveAttribute('href', expect.stringContaining('kind=page'))
    await expect(canvas.queryByText(/was not kept/)).toBeNull()
  },
}
export const AnApiCallAlone = {
  ...at(browserCall(), 'api-calls'),
  parameters: { ...at(browserCall(), 'api-calls').parameters, api: only({ ...browserCall(), tags: ['browser'] }) },
  async play({ canvas }) {
    await expect(await canvas.findByText(/The server's side of this request was not kept/)).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'posts.index' })).toBeVisible()
    await expect(canvas.queryByRole('link', { name: 'what that page did' })).toBeNull()
  },
}
export const AnApiCallToNoRoute = {
  ...at(browserCall(), 'api-calls'),
  parameters: { ...at(browserCall(), 'api-calls').parameters, api: only({ ...browserCall(), route_name: null }) },
  async play({ canvas }) {
    await expect(await canvas.findByText(/was not kept/)).toBeVisible()
    await expect(canvas.queryByText(/Its route:/)).toBeNull()
  },
}
export const AReplay = {
  ...at(replay(), 'api-calls'),
  async play({ canvas }) {
    await expect(await canvas.findByRole('button', { name: /Play/ })).toBeVisible()
  },
}
export const Loading = {
  parameters: { api: { [ONE]: never } },
  async play({ canvas }) {
    await expect(heading(canvas)).toHaveTextContent('Loading…')
  },
}
/** From a link that names only the id, before it is known what it is. */
export const Gone = {
  args: { id: 'pruned' },
  parameters: { route: '/batches/pruned' },
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('Not found'))
    await expect(canvas.getByText('It may have been pruned, or never kept.')).toBeVisible()
    await expect(canvas.queryByRole('button', { name: 'Try again' })).toBeNull()
  },
}
export const Failed = {
  ...outage(ONE),
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('Could not load this'))
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('GET /posts 200'))
  },
}
let asked = 0
/** What else was on its trace is not known: that is not the same as not kept. */
export const RelatedFailed = {
  ...at(browserCall(), 'api-calls'),
  beforeEach: () => void (asked = 0),
  parameters: { ...at(browserCall(), 'api-calls').parameters, api: { [LIST]: (request) => (asked++ ? handlers[LIST](request) : raw(500, '')) } },
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load what else is on its trace.')).toBeVisible()
    await expect(canvas.queryByText(/was not kept/)).toBeNull()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await named(canvas, 'The request on the server')).toBeVisible()
  },
}
export const Phone = {
  globals: { viewport: { value: 'mobile1' } },
  async play({ canvas }) {
    const related = await canvas.findByRole('link', { name: /SendDigest/ })
    await expect(within(related).getByText('SendDigest').getBoundingClientRect().width).toBeGreaterThan(150)
  },
}
