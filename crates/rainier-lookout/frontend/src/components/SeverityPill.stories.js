import { expect } from 'storybook/test'
import SeverityPill from './SeverityPill.vue'

export default { title: 'Work/Severity', component: SeverityPill, argTypes: { severity: { control: 'select', options: ['low', 'medium', 'high', 'critical'] } } }

export const Low = {}
export const Medium = { args: { severity: 'medium' } }
export const High = { args: { severity: 'high' } }
export const Critical = { args: { severity: 'critical' } }
/** One this version does not know is shown by its name, in the quietest colour. */
export const Unknown = {
  args: { severity: 'blocker' },
  async play({ canvas }) {
    await expect(canvas.getByText('blocker')).toHaveClass('bg-zinc-100')
  },
}
