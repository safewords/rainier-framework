import { expect, fn } from 'storybook/test'
import LoadMore from './LoadMore.vue'

/** The next page of a list that reads backwards in time. */
export default { title: 'Tables/Load older', component: LoadMore, args: { onMore: fn() } }

export const Default = {
  async play({ canvas, userEvent, args }) {
    await userEvent.click(canvas.getByRole('button', { name: 'Load older' }))
    await expect(args.onMore).toHaveBeenCalledOnce()
  },
}
/** While it loads the button keeps the focus, and pressing it again asks for nothing. */
export const Loading = {
  args: { loading: true },
  async play({ canvas, userEvent, args }) {
    const button = canvas.getByRole('button', { name: 'Loading…' })
    await userEvent.click(button)
    await expect(button).toHaveFocus()
    await expect(args.onMore).not.toHaveBeenCalled()
  },
}
