import { expect } from 'storybook/test'
import { never, ok } from '../../.storybook/kit/mockApi.js'
import Status from './Status.vue'
import { status } from '../test/fixtures/status.js'
import { mend, outage } from '../test/outage.js'

/** What this Lookout records, how much of it, and for how long. */
export default { title: 'Pages/Status', component: Status, parameters: { page: true } }

const GET = 'GET /_lookout/api/status'
const setting = async (canvas, name) => (await canvas.findByText(name, { selector: 'dt' })).nextElementSibling

export const Default = {
  async play({ canvas }) {
    await expect(await setting(canvas, 'Requests sampled')).toHaveTextContent('10%')
    await expect(await setting(canvas, 'Requests and jobs kept')).toHaveTextContent('48 hours')
    await expect(await setting(canvas, 'N+1 detection')).toHaveTextContent('5 or more repeats, taking 10 ms or more')
    await expect(canvas.getByText('Outgoing HTTP')).toBeVisible()
  },
}
/** Very little sampled is not nothing sampled, and one hour is not "1 hours". */
export const Sparing = {
  parameters: {
    api: {
      [GET]: () =>
        ok({
          data: {
            ...status(),
            enabled: false,
            environment: '',
            sample_rates: { request: 0.0001, job: 0, command: 1 },
            retention: { batches_hours: 1, aggregates_days: 1 },
            n_plus_one: { enabled: false, min_repeats: 5, min_total_ms: 10 },
          },
        }),
    },
  },
  async play({ canvas }) {
    await expect(await setting(canvas, 'Recording')).toHaveTextContent('off')
    await expect(await setting(canvas, 'Environment')).toHaveTextContent('—')
    await expect(await setting(canvas, 'Requests sampled')).toHaveTextContent('<0.1%')
    await expect(await setting(canvas, 'Jobs sampled')).toHaveTextContent('0%')
    await expect(await setting(canvas, 'Requests and jobs kept')).toHaveTextContent(/^1 hour$/)
    await expect(await setting(canvas, 'Measurements kept')).toHaveTextContent(/^1 day$/)
    await expect(await setting(canvas, 'N+1 detection')).toHaveTextContent('off')
  },
}
export const Loading = { parameters: { api: { [GET]: never } } }
export const Failed = {
  ...outage(GET),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the status.')).toBeVisible()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('heading', { name: 'Watchers' })).toBeVisible()
    await expect(canvas.queryByRole('alert')).toBeNull()
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
