import { expect } from 'storybook/test'
import Flags from './Flags.vue'

/** What went wrong with one unit of work, or nothing at all. */
export default { title: 'Work/Flags', component: Flags }

export const None = {
  async play({ canvasElement }) {
    await expect(canvasElement).toHaveTextContent(/^$/)
  },
}
export const Everything = { args: { exception: true, slow: true, tags: ['n+1', 'failed'] } }
/** The recorder writes the tag as `n_plus_one`; older entries have `n+1`. */
export const NPlusOne = {
  args: { tags: ['n_plus_one'] },
  async play({ canvas }) {
    await expect(canvas.getByText('N+1')).toBeVisible()
  },
}
