import { expect, waitFor } from 'storybook/test'
import LineChart from './LineChart.vue'
import { count, time } from '../format.js'
import { series } from '../test/fixtures/numbers.js'
import { before } from '../test/fixtures/time.js'

const requests = series('request', { since: before(6 * 3600), period: 600 })
const at = (p, v) => ({ t: p.bucket_start, v })
const lines = [
  { label: 'Requests', color: 'indigo', points: requests.data.map((p) => at(p, p.count)) },
  { label: 'Forecast', color: 'indigo', dashed: true, points: [at(requests.data.at(-1), requests.data.at(-1).count), ...requests.forecast.map((p) => at(p, Math.round(p.count)))] },
  { label: 'Average', color: 'emerald', axis: 'right', points: requests.data.map((p) => at(p, p.average_us)) },
]

/** Lines over time. The pointer reads the values, and so do the arrow keys: Tab to the chart, then Left, Right, Home, End. */
export default { title: 'Charts/Line chart', component: LineChart, args: { label: 'Requests', series: lines, format: count, formatRight: time } }

const slider = (canvas) => canvas.findByRole('slider', { name: 'Requests: read the values' })

export const Default = {
  async play({ canvas, userEvent }) {
    const values = await slider(canvas)
    await expect(canvas.getByRole('img', { name: /^Requests, a line chart from .* Average: peak .* ms/ })).toBeVisible()
    await userEvent.tab()
    await expect(values).toHaveFocus()
    // It starts at the newest moment, which here is the forecast's end.
    await expect(values).toHaveAttribute('aria-valuetext', expect.stringMatching(/: Forecast \d+$/))
    await userEvent.keyboard('{Home}')
    await expect(values).toHaveAttribute('aria-valuetext', expect.stringMatching(/: Requests [\d,]+, Average .* ms$/))
    await userEvent.keyboard('{ArrowRight}{PageUp}{ArrowLeft}')
    await expect(values).toHaveAttribute('aria-valuenow', '10')
    await userEvent.keyboard('{PageDown}{End}x')
    await expect(Number(values.getAttribute('aria-valuenow'))).toBe(Number(values.getAttribute('aria-valuemax')))
    await userEvent.tab()
    await expect(values).toHaveAttribute('aria-valuetext', '')
  },
}
/** Under the pointer: the crosshair and the values at the nearest recorded time. */
export const Hovering = {
  async play({ canvas, userEvent }) {
    const values = await slider(canvas)
    const box = values.getBoundingClientRect()
    const to = (part) => userEvent.pointer({ target: values, coords: { clientX: box.left + box.width * part, clientY: box.top + 20 } })
    await to(0.02)
    await expect(values).toHaveAttribute('aria-valuenow', '1')
    await to(0.9)
    await waitFor(() => expect(Number(values.getAttribute('aria-valuenow'))).toBeGreaterThan(30))
    await userEvent.unhover(values)
    await expect(values).toHaveAttribute('aria-valuetext', '')
    await to(0.5)
  },
}
/** One line needs no key: the heading beside it says what it is. */
export const OneLine = { args: { series: lines.slice(0, 1), height: 110, formatRight: undefined } }
export const OnePoint = { args: { series: [{ label: 'Requests', color: 'rose', points: [{ t: before(60), v: 4 }] }], format: undefined },
  async play({ canvas }) {
    await slider(canvas)
    for (const tick of ['0', '1', '2', '3', '4']) await expect(canvas.getByText(tick)).toBeInTheDocument()
  },
}
/** The right-hand axis counts in the same unit as the left when it is given none of its own. */
export const OneUnit = {
  args: { format: count, formatRight: undefined },
  async play({ canvas }) {
    await expect(await canvas.findByRole('img', { name: /Average: peak [\d,]+(?! ?ms)/ })).toBeVisible()
  },
}
export const AllZero = { args: { series: [{ label: 'Requests', color: 'zinc', points: requests.data.map((p) => at(p, 0)) }] } }
export const Empty = {
  args: { series: [{ label: 'Requests', color: 'indigo', points: [] }] },
  async play({ canvas }) {
    await expect(canvas.getByText('No data in this window.')).toBeVisible()
    await expect(canvas.queryByRole('slider')).toBeNull()
  },
}
const days = series('job', { since: before(7 * 86_400), period: 3600 })
/** Days rather than hours along the bottom, from a range that starts before the data does. */
export const AWeek = {
  args: { label: 'Requests', xDomain: [before(8 * 86_400), before(0)], axisWidth: 56, series: [{ label: 'Jobs', color: 'amber', points: days.data.map((p) => at(p, p.count)) }] },
}
export const AYear = { args: { xDomain: [before(400 * 86_400), before(0)] } }
/** A width where each day has room for its midnight and its noon. */
export const TwoDays = { args: { xDomain: [before(2 * 86_400), before(0)] } }
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
