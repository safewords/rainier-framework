import { expect } from 'storybook/test'
import AggregateCard from './AggregateCard.vue'
import { issueRoute } from '../format.js'
import { aggregates } from '../test/fixtures/numbers.js'

/** The slowest or the most frequent of one kind of thing, over the header's window. */
export default {
  title: 'Tables/Aggregates',
  component: AggregateCard,
  args: { title: 'Slowest routes', hint: 'by worst time', keyLabel: 'Route', rows: aggregates('request'), link: (row) => issueRoute('request', row.key) },
}

export const Slowest = {
  args: { secondary: (row) => ({ to: { name: 'batches', query: { route: row.key } }, label: 'Requests →' }) },
  async play({ canvas }) {
    await expect(canvas.getAllByRole('row')[1]).toHaveTextContent('posts.index')
    await expect(canvas.getByRole('link', { name: 'Requests → for posts.index' })).toHaveAttribute('href', '/batches?route=posts.index')
  },
}
export const MostFrequent = {
  args: { title: 'Most frequent exceptions', hint: 'by count', order: 'count', timed: false, keyLabel: 'Exception', rows: aggregates('exception'), link: (row) => issueRoute('exception', row.key) },
}
export const ByAverage = { args: { order: 'average', hint: 'by average' } }
export const NoLinks = { args: { link: undefined, title: 'Queries', keyLabel: undefined, rows: aggregates('query') } }
export const Loading = { args: { rows: [], loading: true } }
export const Empty = { args: { rows: [] } }
export const Phone = { globals: { viewport: { value: 'mobile1' } }, args: Slowest.args }
