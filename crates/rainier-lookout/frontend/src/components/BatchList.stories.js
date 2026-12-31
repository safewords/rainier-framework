import { expect } from 'storybook/test'
import BatchList from './BatchList.vue'
import { all, summary } from '../test/fixtures/batches.js'

const batches = all().map(summary)

/** Units of work: requests, jobs, commands, page views. A row opens the whole of one. */
export default { title: 'Tables/Work', component: BatchList, args: { batches, label: 'Requests' } }

export const Default = {
  async play({ canvas, userEvent }) {
    await expect(canvas.getByRole('link', { name: /GET \/posts 200/ })).toHaveAttribute('href', '/requests/0193a001-slow-request')
    const sort = async (name, first) => {
      await userEvent.click(canvas.getByRole('button', { name }))
      await expect(canvas.getAllByRole('row')[1]).toHaveTextContent(first)
    }
    await sort('Status', 'SendDigest')
    await sort('Entries', 'GET /posts')
    await sort('User', 'GET /posts')
    await sort('Duration', 'replay /feed')
    await sort('When', 'SendDigest')
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
export const Loading = { args: { batches: [], loading: true } }
export const Empty = { args: { batches: [] } }
