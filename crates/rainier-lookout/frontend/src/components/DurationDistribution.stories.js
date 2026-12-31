import { expect, waitFor } from 'storybook/test'
import DurationDistribution from './DurationDistribution.vue'
import { histogram } from '../test/fixtures/numbers.js'

const both = (a, b) => ({ ...a, ...b })
/** How a family's durations are spread, on a log scale. Tab to it and use the arrow keys to read any point of the curve. */
export default { title: 'Charts/Durations', component: DurationDistribution, args: { histogram: histogram(4820, 189), max: 2_400_000 } }

const slider = (canvas) => canvas.getByRole('slider', { name: 'Durations: read the spread' })

export const Default = {
  async play({ canvas, userEvent }) {
    await expect(canvas.getByRole('img', { name: /^Distribution of 4820 durations on a log scale: median 2\d\dms/ })).toBeVisible()
    await userEvent.tab()
    await expect(slider(canvas)).toHaveFocus()
    await expect(slider(canvas)).toHaveAttribute('aria-valuetext', expect.stringMatching(/^2\d\d(\.\d)?ms: [4-7]\d% of occurrences took this long or less$/))
    await userEvent.keyboard('{End}{ArrowRight}')
    await expect(slider(canvas)).toHaveAttribute('aria-valuetext', expect.stringContaining('100% of'))
    await userEvent.keyboard('{Home}{ArrowLeft}')
    await expect(slider(canvas)).toHaveAttribute('aria-valuetext', expect.stringContaining(': 0% of'))
    await userEvent.keyboard('{PageUp}{PageDown}{ArrowUp}{ArrowDown}x')
    await expect(slider(canvas)).toHaveAttribute('aria-valuenow', '0')
    await userEvent.tab()
    await expect(slider(canvas)).toHaveAttribute('aria-valuetext', '')
  },
}
export const Hovering = {
  async play({ canvas, userEvent }) {
    const box = slider(canvas).getBoundingClientRect()
    await userEvent.pointer({ target: slider(canvas), coords: { clientX: box.left + box.width / 2, clientY: box.top + 10 } })
    await expect(slider(canvas)).toHaveAttribute('aria-valuenow', '50')
    await userEvent.unhover(slider(canvas))
    await expect(slider(canvas)).toHaveAttribute('aria-valuetext', '')
  },
}
/** The usual case, and the one stuck behind a lock: the curve keeps both humps. */
export const TwoHumps = { args: { histogram: both(histogram(900, 2), histogram(300, 4000)), max: 20_000_000 } }
/** From the occurrences on the page, for a range recorded before histograms were kept. */
export const FromOccurrences = { args: { histogram: null, max: null, values: [180, 0, 900, 1200, 1300, 2400, 90_000] } }
export const AllTheSame = { args: { histogram: null, values: [5000, 5000, 5000, 5000] } }
export const OneOccurrence = { args: { histogram: null, values: [3000] } }
export const Instant = { args: { histogram: { 0: 12, 1: 3 }, max: 1 } }
export const Nothing = {
  args: { histogram: null },
  async play({ canvas }) {
    await expect(canvas.getByText('No durations to draw.')).toBeVisible()
  },
}
/** Percentiles too close to name apart share one name, and no two names are drawn over each other. */
export const Phone = {
  globals: { viewport: { value: 'mobile1' } },
  async play({ canvasElement }) {
    const boxes = () => [...canvasElement.querySelectorAll('[data-label]')].map((el) => el.getBoundingClientRect())
    await waitFor(() => expect(boxes().every((box, i, all) => i === 0 || box.left >= all[i - 1].right)).toBe(true))
    await expect([...canvasElement.querySelectorAll('[data-label]')].map((el) => el.textContent).join(' ')).toBe('p50 p90 p95 p99')
  },
}
