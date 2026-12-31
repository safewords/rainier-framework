import { expect } from 'storybook/test'
import NotFound from './NotFound.vue'
import { where } from '../test/router.js'

/** An address that is no page of Lookout's. */
export default { title: 'Pages/Not found', component: NotFound, parameters: { page: true, route: '/no/such/page' } }

export const Default = {
  async play({ canvas, userEvent }) {
    await userEvent.click(canvas.getByRole('link', { name: 'Back to the dashboard' }))
    await expect(where().name).toBe('dashboard')
  },
}
