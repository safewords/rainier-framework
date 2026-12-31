import { expect } from 'storybook/test'
import UserCard from './UserCard.vue'
import { slowRequest } from '../test/fixtures/batches.js'

const { user } = slowRequest().entries[0].content

/** Who made a request: what the application described (`Lookout::describe_user`), or just the id. */
export default { title: 'Work/User', component: UserCard, args: { userId: '42', guard: 'web' } }

export const Described = {
  args: { user },
  async play({ canvas }) {
    await expect(canvas.getByText('AM')).toBeInTheDocument()
    await expect(canvas.getByText('{"seats":5}')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'Their requests' })).toHaveAttribute('href', '/batches?kind=request&user=42')
  },
}
export const IdOnly = {
  async play({ canvas }) {
    await expect(canvas.getAllByText('42')[0]).toHaveAttribute('aria-hidden', 'true')
  },
}
export const EmailOnly = { args: { user: { id: '7', email: 'sam@example.com' }, guard: null } }
/** The application described somebody it has no id for. */
export const NoId = {
  args: { user: {}, userId: null, guard: null },
  async play({ canvas }) {
    await expect(canvas.queryByRole('link')).toBeNull()
  },
}
