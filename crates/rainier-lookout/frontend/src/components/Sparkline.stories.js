import { expect } from 'storybook/test'
import Sparkline from './Sparkline.vue'

/** A trend small enough for a table cell. Its highest and latest values are in its name. */
export default { title: 'Charts/Sparkline', component: Sparkline, argTypes: { color: { control: 'select', options: ['indigo', 'rose', 'amber'] } } }

export const Rising = {
  args: { points: [2, 4, 3, 8, 12, 9, 1400], color: 'amber' },
  async play({ canvas }) {
    await expect(canvas.getByRole('img', { name: `Trend: highest ${(1400).toLocaleString()}, latest ${(1400).toLocaleString()}` })).toBeVisible()
  },
}
export const OnePoint = { args: { points: [5] } }
export const AllZero = { args: { points: [0, 0, 0], color: 'rose' } }
export const Nothing = {
  async play({ canvas }) {
    await expect(canvas.getByRole('img', { name: 'No data' })).toBeInTheDocument()
  },
}
