import { ref } from 'vue'
import { expect } from 'storybook/test'
import TimeAgo from './TimeAgo.vue'

const at = '2026-03-02T09:00:00Z'
const now = ref(Date.parse(at))

/** How long ago something was, kept up to date by the shell's one clock. The exact time is its tooltip. */
export default { title: 'Parts/Time ago', component: TimeAgo, args: { at }, decorators: [() => ({ provide: { now }, template: '<story />' })] }

export const Ticking = {
  async play({ canvas }) {
    now.value = Date.parse(at)
    await expect(await canvas.findByText('just now')).toHaveAttribute('datetime', at)
    now.value += 95_000
    await expect(await canvas.findByText('1m ago')).toHaveAttribute('title', new Date(at).toLocaleString())
  },
}
