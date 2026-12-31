import { expect, waitFor } from 'storybook/test'
import Sparkline from './Sparkline.vue'
import StatTile from './StatTile.vue'

/** One headline number, with what it is measured over. A long value shrinks until all of it fits. */
export default {
  title: 'Parts/Stat tile',
  component: StatTile,
  args: { label: 'Requests', value: '19,130', hint: 'in the last 24h' },
  argTypes: { tone: { control: 'select', options: ['neutral', 'warn', 'bad'] } },
  decorators: [() => ({ template: '<div style="width:11rem"><story /></div>' })],
}

const fits = async ({ canvas, args }) => {
  const value = canvas.getByText(args.value)
  await waitFor(() => expect(value.scrollWidth).toBeLessThanOrEqual(value.clientWidth + 1))
  return value
}

export const Default = { play: fits }
export const Bad = { args: { label: 'Exceptions', value: 14, tone: 'bad', hint: '' } }
export const Warning = { args: { label: 'Worst', value: '9.10 s', tone: 'warn' } }
export const WithATrend = {
  render: (args) => ({ components: { StatTile, Sparkline }, setup: () => ({ args }), template: '<StatTile v-bind="args"><Sparkline :points="[1,4,2,6]" /></StatTile>' }),
}
export const LongValue = {
  args: { value: '1,204,337,912,004' },
  async play(context) {
    const value = await fits(context)
    await expect(Number.parseInt(value.style.fontSize, 10)).toBeLessThan(24)
  },
}
export const Loading = {
  args: { loading: true },
  async play({ canvas }) {
    await expect(canvas.getByText('Loading')).toBeInTheDocument()
    await expect(canvas.queryByText('19,130')).toBeNull()
  },
}
