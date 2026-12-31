import { expect } from 'storybook/test'
import StackTrace from './StackTrace.vue'
import { BACKTRACE, FRAMES } from '../test/fixtures/batches.js'

/** Where a failure came from: the application's own frames, and the whole backtrace behind a button. */
export default { title: 'Work/Stack trace', component: StackTrace, args: { frames: FRAMES, backtrace: BACKTRACE } }

export const Default = {
  async play({ canvas, userEvent }) {
    await userEvent.click(canvas.getByRole('button', { name: 'Full backtrace' }))
    const full = canvas.getByRole('region', { name: 'Full backtrace' })
    await userEvent.tab()
    await expect(full).toHaveFocus()
    // The application's own lines stand out from the runtime's.
    await expect(canvas.getByText(/1: shop::orders::load/)).toHaveClass('font-semibold')
    await expect(canvas.getByText(/2: tokio::runtime/)).not.toHaveClass('font-semibold')
    await userEvent.click(canvas.getByRole('button', { name: 'Hide full backtrace' }))
    await expect(full).not.toBeInTheDocument()
  },
}
export const FramesOnly = { args: { backtrace: '' } }
export const NoApplicationFrames = { args: { frames: [] } }
export const NoStack = {
  args: { frames: [], backtrace: '' },
  async play({ canvas }) {
    await expect(canvas.getByText(/No stack was recorded/)).toBeVisible()
  },
}
