import { expect, fn } from 'storybook/test'
import ErrorBox from './ErrorBox.vue'
import { ApiError } from '../api.js'

/** Something failed: what, why, and a way to try again. */
export default { title: 'Parts/Error', component: ErrorBox, args: { error: new ApiError(500, 'Lookout answered with an error (500).'), what: 'Could not load the requests.', retry: fn() } }

export const Default = {
  async play({ canvas, userEvent, args }) {
    await expect(canvas.getByRole('alert')).toHaveTextContent('Could not load the requests.')
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(args.retry).toHaveBeenCalledOnce()
  },
}
/** The server's own message, when there is nothing better to say. */
export const MessageOnly = { args: { what: '', retry: null } }
export const Validation = {
  args: { error: new ApiError(422, 'The query is not valid.', { limit: ['The limit may not be greater than 200.'], since: ['The since must be a time.'] }) },
  async play({ canvas }) {
    await expect(canvas.getAllByRole('listitem')).toHaveLength(2)
  },
}
export const Nothing = {
  args: { error: null },
  async play({ canvas }) {
    await expect(canvas.queryByRole('alert')).toBeNull()
  },
}
