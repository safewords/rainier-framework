import { expect } from 'storybook/test'
import ClientCard from './ClientCard.vue'
import { slowRequest } from '../test/fixtures/batches.js'

const { client } = slowRequest().entries[0].content

/** What made a request, from the headers it carried (LOOKOUT_CAPTURE_CLIENT). */
export default { title: 'Work/Client', component: ClientCard, args: { client } }

export const Browser = {
  async play({ canvas }) {
    await expect(canvas.getByText('Chrome 143')).toBeVisible()
  },
}
export const Phone = { args: { client: { ...client, device: 'mobile', model: 'Pixel 9', browser: { name: 'Chrome' } } } }
/** A command-line client says little: what it left out is not listed. */
export const OnlyAnAgent = {
  args: { client: { user_agent: 'curl/8.10.1' } },
  async play({ canvas }) {
    await expect(canvas.queryByText('Browser')).toBeNull()
    await expect(canvas.getByText('curl/8.10.1')).toBeVisible()
  },
}
export const NoAgent = { args: { client: { ip: '203.0.113.0/24' } } }
