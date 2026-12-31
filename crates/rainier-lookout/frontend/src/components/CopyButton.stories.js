import { expect, spyOn, waitFor } from 'storybook/test'
import CopyButton from './CopyButton.vue'

/** Copies a text, and says whether it did: the browser may refuse, and does on a page that is not https. */
export default { title: 'Parts/Copy button', component: CopyButton, args: { text: 'https://app.example.com/mcp', what: 'the address' } }

const writes = (answer) => spyOn(navigator.clipboard, 'writeText').mockImplementation(answer)
export const Default = {
  async play({ canvas, userEvent, args }) {
    const write = writes(async () => {})
    const button = canvas.getByRole('button', { name: 'Copy the address' })
    await userEvent.click(button)
    await waitFor(() => expect(canvas.getByRole('status')).toHaveTextContent('Copied'))
    await expect(write).toHaveBeenCalledWith(args.text)
    // Copied again, it is said for as long again, and then taken away.
    await userEvent.click(button)
    await waitFor(() => expect(canvas.getByRole('status')).toBeEmptyDOMElement(), { timeout: 4500 })
  },
}
export const Refused = {
  async play({ canvas, userEvent }) {
    writes(async () => {
      throw new DOMException('Write permission denied.', 'NotAllowedError')
    })
    await userEvent.click(canvas.getByRole('button', { name: 'Copy the address' }))
    await expect(await canvas.findByText('Not copied. Select it instead.')).toBeVisible()
  },
}
