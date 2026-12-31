import { ref } from 'vue'
import { expect } from 'storybook/test'
import Waterfall from './Waterfall.vue'
import { batch, entry, failedRequest, slowRequest } from '../test/fixtures/batches.js'

/** Everything one unit of work did, in order, each under what caused it. Every row says in words when it started and how long it took. */
export default {
  title: 'Charts/Waterfall',
  component: Waterfall,
  args: { batch: slowRequest() },
  render: (args) => ({
    components: { Waterfall },
    setup: () => ({ args, selected: ref(null) }),
    template: '<Waterfall v-bind="args" :selected="selected" @select="selected = $event" />',
  }),
}

export const Default = {
  async play({ canvas, userEvent }) {
    const query = canvas.getByRole('button', { name: /slow SELECT \* FROM posts.* starts at 20\.0ms, takes 640ms/ })
    await userEvent.tab()
    await userEvent.tab()
    await expect(query).toHaveFocus()
    await userEvent.keyboard('{Enter}')
    await expect(query).toHaveAttribute('aria-expanded', 'true')
    // The slow query is one row, not two.
    await expect(canvas.queryByText(/slow query:/)).toBeNull()
  },
}
export const Failed = { args: { batch: failedRequest() } }
const nested = (depth) => {
  const entries = [entry('request', 'GET /deep 200', 0, 40)]
  for (let i = 1; i <= depth; i++) entries.push(entry('query', `level ${i}`, i, 40 - i, { parent_span_id: entries[i - 1].span_id }))
  return batch({ id: 'deep', summary: 'GET /deep 200', duration_us: 40_000 }, [...entries, entry('metric', 'a type this version does not know', 30, 1)])
}
/** Deeper than eight levels the indent stops, so the text keeps its room. */
export const Deep = { args: { batch: nested(11) } }
/** On the narrowest phone each row still says what it was, not only what kind of thing. */
export const Phone = {
  globals: { viewport: { value: 'mobile1' } },
  async play({ canvasElement }) {
    for (const summary of canvasElement.querySelectorAll('[data-summary]')) {
      const room = summary.parentElement.getBoundingClientRect().right - summary.getBoundingClientRect().left
      await expect(room).toBeGreaterThan(80)
    }
  },
}
