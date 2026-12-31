import { expect, fn, waitFor } from 'storybook/test'
import RangePicker from './RangePicker.vue'

/** Two dates from a calendar, the header's custom window. Arrow keys walk the days, Page Up and Page Down the months. At most 60 days, none of them in the future. */
export default {
  title: 'Parts/Date range',
  component: RangePicker,
  args: { from: '2026-03-02', to: '2026-03-10', active: true, onApply: fn(), onClear: fn() },
  decorators: [() => ({ template: '<div class="relative flex min-h-[27rem] justify-start"><story /></div>' })],
}

const spoken = (y, m, d) => new Date(y, m - 1, d).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' })
const day = (canvas, ...date) => canvas.getByRole('button', { name: spoken(...date) })
const opener = (canvas) => canvas.getByRole('button', { name: 'Custom date range' })
const summary = (canvas) => canvas.getByRole('status')
async function open({ canvas, userEvent }) {
  await userEvent.click(opener(canvas))
  return canvas.findByRole('dialog', { name: 'Custom date range' })
}

export const Default = {
  async play(context) {
    const { canvas, userEvent, args } = context
    await open(context)
    // It opens on the range in use, with the keyboard on its first day.
    await waitFor(() => expect(day(canvas, 2026, 3, 2)).toHaveFocus())
    await expect(day(canvas, 2026, 3, 10)).toHaveAttribute('aria-pressed', 'true')
    await userEvent.click(day(canvas, 2026, 3, 20))
    await expect(summary(canvas)).toHaveTextContent('Now choose the end date.')
    await userEvent.click(day(canvas, 2026, 3, 12))
    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    await expect(args.onApply).toHaveBeenCalledWith({ from: '2026-03-12', to: '2026-03-20' })
    await expect(opener(canvas)).toHaveFocus()
    await expect(canvas.queryByRole('dialog')).toBeNull()
  },
}
export const Keyboard = {
  async play(context) {
    const { canvas, userEvent } = context
    await open(context)
    await waitFor(() => expect(day(canvas, 2026, 3, 2)).toHaveFocus())
    const go = async (keys, ...date) => {
      await userEvent.keyboard(keys)
      await waitFor(() => expect(day(canvas, ...date)).toHaveFocus())
    }
    await go('{ArrowRight}', 2026, 3, 3)
    await go('{ArrowDown}', 2026, 3, 10)
    await go('{ArrowLeft}', 2026, 3, 9)
    await go('{ArrowUp}', 2026, 3, 2)
    await go('{End}', 2026, 3, 7)
    await go('{Home}', 2026, 3, 1)
    // A month as long as this one, then the last day of a shorter one.
    await go('{PageUp}', 2026, 2, 1)
    await go('{PageDown}', 2026, 3, 1)
    await go('{ArrowLeft}', 2026, 2, 28)
    await go('{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{ArrowRight}{ArrowRight}{ArrowRight}', 2026, 3, 31)
    await go('{PageUp}', 2026, 2, 28)
    await go('q', 2026, 2, 28)
    await userEvent.keyboard('{Enter}')
    await expect(day(canvas, 2026, 2, 28)).toHaveAttribute('aria-pressed', 'true')
    await userEvent.keyboard('{Escape}')
    await expect(canvas.queryByRole('dialog')).toBeNull()
    await expect(opener(canvas)).toHaveFocus()
    await userEvent.keyboard('{Escape}')
  },
}
/** Mid-month: on its last day a month has no day to come. The clock runs on from there. */
function onTheDay(date) {
  const Real = Date
  const ahead = date - Real.now()
  globalThis.Date = class extends Real {
    constructor(...given) {
      super(...(given.length ? given : [Real.now() + ahead]))
    }
    static now() {
      return Real.now() + ahead
    }
  }
  return () => (globalThis.Date = Real)
}

/** Nothing past today can be chosen, and the next month cannot be opened. */
export const NoRangeYet = {
  args: { from: '', to: '', active: false },
  beforeEach: () => onTheDay(new Date(2026, 2, 16, 12)),
  async play(context) {
    const { canvas, userEvent, args } = context
    await open(context)
    const now = new Date()
    const today = [now.getFullYear(), now.getMonth() + 1, now.getDate()]
    await waitFor(() => expect(day(canvas, ...today)).toHaveFocus())
    await userEvent.keyboard('{ArrowRight}')
    await waitFor(() => expect(day(canvas, ...today)).toHaveFocus())
    const next = canvas.getByRole('button', { name: 'Next month' })
    await expect(next).toHaveAttribute('aria-disabled', 'true')
    await userEvent.click(next)
    await expect(day(canvas, ...today)).toBeVisible()
    await userEvent.click(canvas.getByRole('button', { name: 'Previous month' }))
    await userEvent.click(next)
    await expect(day(canvas, ...today)).toBeVisible()

    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    await expect(canvas.getByRole('alert')).toHaveTextContent('Choose a start date and an end date first.')
    await expect(args.onApply).not.toHaveBeenCalled()
    await userEvent.click(day(canvas, ...today))
    await expect(canvas.queryByRole('alert')).toBeNull()
    // Clear undoes the pick. It does not touch the 7d the header is on.
    await userEvent.click(canvas.getByRole('button', { name: 'Clear' }))
    await expect(summary(canvas)).toHaveTextContent('Choose a start date, then an end date.')
    await expect(args.onClear).not.toHaveBeenCalled()
  },
}
/** Sixty days, both ends included, and not one more. */
export const TooLong = {
  args: { from: '2026-01-01', to: '2026-01-02' },
  async play(context) {
    const { canvas, userEvent, args } = context
    await open(context)
    const pick = async (...last) => {
      await userEvent.click(day(canvas, 2026, 1, 1))
      await userEvent.click(canvas.getByRole('button', { name: 'Next month' }))
      await userEvent.click(canvas.getByRole('button', { name: 'Next month' }))
      await userEvent.click(day(canvas, ...last))
    }
    await pick(2026, 3, 2)
    await expect(canvas.getByRole('alert')).toHaveTextContent('That is 61 days. Choose 60 or fewer.')
    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    await expect(args.onApply).not.toHaveBeenCalled()
    await userEvent.click(canvas.getByRole('button', { name: 'Previous month' }))
    await userEvent.click(canvas.getByRole('button', { name: 'Previous month' }))
    await pick(2026, 3, 1)
    await userEvent.click(canvas.getByRole('button', { name: 'Apply' }))
    await expect(args.onApply).toHaveBeenCalledWith({ from: '2026-01-01', to: '2026-03-01' })
  },
}
export const Clearing = {
  async play(context) {
    const { canvas, userEvent, args } = context
    await open(context)
    await userEvent.click(canvas.getByRole('button', { name: 'Clear' }))
    await expect(args.onClear).toHaveBeenCalledOnce()
    await expect(opener(canvas)).toHaveFocus()
  },
}
/** A press anywhere else closes it. So does its own button. */
export const Closing = {
  args: { from: '2026-03-10', to: 'soon' },
  async play(context) {
    const { canvas, canvasElement, userEvent } = context
    const dialog = await open(context)
    await userEvent.click(canvas.getByText('Mo'))
    await expect(dialog).toBeVisible()
    await expect(summary(canvas)).toHaveTextContent('Now choose the end date.')
    await userEvent.click(canvasElement)
    await waitFor(() => expect(canvas.queryByRole('dialog')).toBeNull())
    await userEvent.click(canvasElement)
    await open(context)
    await userEvent.click(opener(canvas))
    await expect(canvas.queryByRole('dialog')).toBeNull()
  },
}
/** On a phone it spans the bar it opens from, so none of it is off the screen. */
export const Phone = {
  globals: { viewport: { value: 'mobile1' } },
  decorators: [() => ({ template: '<div class="relative flex min-h-[28rem] justify-end"><story /></div>' })],
  async play(context) {
    const box = (await open(context)).getBoundingClientRect()
    await expect(box.left).toBeGreaterThanOrEqual(0)
    await expect(box.right).toBeLessThanOrEqual(window.innerWidth)
  },
}
