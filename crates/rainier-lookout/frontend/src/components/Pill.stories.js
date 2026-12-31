import { expect } from 'storybook/test'
import Pill from './Pill.vue'

const text = (label) => ({ render: (args) => ({ components: { Pill }, setup: () => ({ args }), template: `<Pill v-bind="args">${label}</Pill>` }) })

/** A small label with a colour that means something. The word always says it too. */
export default { title: 'Parts/Pill', component: Pill, argTypes: { tone: { control: 'select', options: ['neutral', 'ok', 'warn', 'bad', 'info', 'accent'] } } }

export const Neutral = { ...text('guest'), args: { tone: 'neutral' } }
export const Every = {
  render: () => ({ components: { Pill }, template: '<div class="flex flex-wrap gap-1"><Pill v-for="t in [\'neutral\',\'ok\',\'warn\',\'bad\',\'info\',\'accent\']" :key="t" :tone="t">{{ t }}</Pill></div>' }),
}
export const UnknownTone = {
  ...text('new'),
  args: { tone: 'purple' },
  async play({ canvas }) {
    await expect(canvas.getByText('new')).toHaveClass('bg-zinc-100')
  },
}
