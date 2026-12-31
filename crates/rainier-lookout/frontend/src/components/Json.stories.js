import { expect } from 'storybook/test'
import Json from './Json.vue'
import { exceptionEntry } from '../test/fixtures/batches.js'

/** An entry's whole content, as recorded. It scrolls in its own box, which the keyboard can reach. */
export default { title: 'Parts/Json', component: Json, args: { label: 'Entry content' } }

export const Default = {
  args: { value: exceptionEntry().content },
  async play({ canvas, userEvent }) {
    await userEvent.tab()
    await expect(canvas.getByRole('region', { name: 'Entry content' })).toHaveFocus()
  },
}
export const Nothing = { args: { value: null } }
/** Past 64 KB the rest is left to the API: a browser is slow to lay out more. */
export const TooLong = {
  args: { value: { rows: Array.from({ length: 6000 }, (_, i) => `row ${i}`) } },
  async play({ canvas }) {
    await expect(canvas.getByRole('region').textContent).toMatch(/the API has the whole entry\)$/)
  },
}
