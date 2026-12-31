import { expect, waitFor } from 'storybook/test'
import { ref } from 'vue'
import { fail, never, ok } from '../../.storybook/kit/mockApi.js'
import BrowserView from './BrowserView.vue'
import { batch, browserCall, entry } from '../test/fixtures/batches.js'

const report = (content) => batch({ id: 'b1', kind: 'browser', summary: 'api /posts 200' }, [entry('custom', 'api /posts 200', 0, 80, { content })])

/** A request as the browser that made it saw it (LOOKOUT_RUM): where the time went around the server's part. */
export default { title: 'Work/In the browser', component: BrowserView }

export const Default = {
  args: { batch: browserCall(), serverUs: 1_240_000 },
  async play({ canvas }) {
    await expect(canvas.getByRole('img', { name: /Waiting 1290 ms/ })).toBeVisible()
    await expect(canvas.getByText('Outside the server').nextElementSibling).toHaveTextContent('172ms')
    await expect(canvas.getByText('1.6 MB')).toBeVisible()
  },
}
/** The server's time comes from `Server-Timing` when its own record was not kept. */
export const ToldByTheResponse = {
  args: { batch: browserCall() },
  async play({ canvas }) {
    await expect(canvas.getByText('On the server').nextElementSibling).toHaveTextContent('1.24s')
  },
}
export const FromAnotherOrigin = {
  args: { batch: report({ timing: { duration: 80, queued: 3, transfer: 0, decoded: 512 } }) },
  async play({ canvas }) {
    await expect(canvas.getByText(/The browser withheld the phases/)).toBeVisible()
    await expect(canvas.getByText('from cache')).toBeVisible()
  },
}
export const LittleKnown = {
  args: { batch: report({ timing: { duration: 0, transfer: 900 }, device: { platform: 'Linux', mobile: true, connection: { type: 'wifi' }, screen: '800x600' }, page: { vitals: {} } }) },
}
export const NothingKnown = { args: { batch: batch({ id: 'b2', kind: 'browser', summary: 'api /posts' }) } }
export const ById = {
  args: { id: '0193a005-browser-call' },
  async play({ canvas }) {
    await expect(await canvas.findByText('Safari 18.1')).toBeVisible()
  },
}
export const Loading = { args: { id: 'b1' }, parameters: { api: { 'GET /_lookout/api/batches/:id': never } } }
let answers = null
/** The answer for the report before is late, and is dropped. */
export const LateAnswer = {
  beforeEach: () => void (answers = {}),
  parameters: { api: { 'GET /_lookout/api/batches/:id': ({ params }) => new Promise((resolve) => (answers[params.id] = resolve)) } },
  render: () => ({ components: { BrowserView }, setup: () => ({ id: ref('first') }), template: '<button type="button" @click="id = \'second\'">Next</button><BrowserView :id="id" />' }),
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(answers.first).toBeDefined())
    await userEvent.click(canvas.getByRole('button', { name: 'Next' }))
    await waitFor(() => expect(answers.second).toBeDefined())
    answers.second(ok({ data: browserCall() }))
    await expect(await canvas.findByText('Safari 18.1')).toBeVisible()
    answers.first(ok({ data: report({ device: { platform: 'Linux' } }) }))
    await new Promise((resolve) => setTimeout(resolve, 100))
    await expect(canvas.queryByText('Linux')).toBeNull()
  },
}
let broken = true
export const Failed = {
  args: { id: '0193a005-browser-call' },
  parameters: { api: { 'GET /_lookout/api/batches/:id': () => (broken ? fail(500) : ok({ data: browserCall() })) } },
  async play({ canvas, userEvent }) {
    broken = true
    await expect(await canvas.findByRole('alert')).toHaveTextContent('Could not load this report.')
    broken = false
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByText('Safari 18.1')).toBeVisible()
  },
}
