import { expect } from 'storybook/test'
import BatchStatus from './BatchStatus.vue'

/** How a request, job or command ended: its HTTP status, or a word when it has none. */
export default { title: 'Work/Status', component: BatchStatus }

const is = (text, tone) => async ({ canvas }) => expect(canvas.getByText(text)).toHaveClass(`text-${tone}`)

export const Fine = { args: { batch: { status: 200 } }, play: is('200', 'emerald-700') }
export const Redirect = { args: { batch: { status: 302 } }, play: is('302', 'sky-700') }
export const ClientError = { args: { batch: { status: 422 } }, play: is('422', 'amber-800') }
export const ServerError = { args: { batch: { status: 500 } }, play: is('500', 'rose-700') }
export const FailedJob = { args: { batch: { status: null, has_exception: true } }, play: is('failed', 'rose-700') }
export const FinishedJob = { args: { batch: { status: null, has_exception: false } }, play: is('done', 'emerald-700') }
