import { expect, fn, spyOn, waitFor } from 'storybook/test'
import DataTable from './DataTable.vue'
import { where } from '../test/router.js'
import { before } from '../test/fixtures/time.js'

const rows = [
  { id: 'a', name: 'posts.index', hits: 4820, seen: before(60), hit: true },
  { id: 'b', name: 'orders.store', hits: 310, seen: before(4000), hit: false },
  { id: 'c', name: 'health', hits: null, seen: before(9), hit: null },
  { id: 'd', name: 'post10', hits: null, seen: before(900), hit: null },
]
const columns = [
  { key: 'name', label: 'Route', sortable: true },
  { key: 'hits', label: 'Hits', title: 'How often', sortable: true, align: 'right' },
  { key: 'hit', label: 'Cached', sortable: true, text: (r) => (r.hit === null ? null : r.hit ? 'yes' : 'no') },
  { key: 'seen', label: 'Seen', sortable: true, value: (r) => r.seen, text: () => 'lately' },
  { key: 'pick', label: 'Pick', hiddenLabel: true, value: () => null },
]

/** Lookout's one table. Headers sort, the first column is a real link, and a click anywhere on a row follows it. On a phone each row is a card. */
export default {
  title: 'Tables/Table',
  component: DataTable,
  args: { columns, rows, label: 'routes', filterable: true, to: (row) => ({ name: 'case', params: { id: row.id } }) },
}

const names = (canvas) => canvas.getAllByRole('link').map((a) => a.textContent)

export const Default = {
  async play({ canvas, userEvent }) {
    await userEvent.click(canvas.getByRole('button', { name: 'Route' }))
    await expect(names(canvas)).toEqual(['health', 'orders.store', 'post10', 'posts.index'])
    await expect(canvas.getByRole('columnheader', { name: 'Route' })).toHaveAttribute('aria-sort', 'ascending')
    // Biggest first for a number, and what is blank stays last whichever way.
    await userEvent.click(canvas.getByRole('button', { name: 'Hits' }))
    await expect(names(canvas)).toEqual(['posts.index', 'orders.store', 'health', 'post10'])
    await userEvent.click(canvas.getByRole('button', { name: 'Hits' }))
    await expect(names(canvas)).toEqual(['orders.store', 'posts.index', 'health', 'post10'])
    await userEvent.click(canvas.getByRole('button', { name: 'Hits' }))
    await expect(canvas.getByRole('columnheader', { name: 'Hits' })).toHaveAttribute('aria-sort', 'descending')
    await userEvent.click(canvas.getByRole('button', { name: 'Cached' }))
    await expect(names(canvas).slice(0, 2)).toEqual(['orders.store', 'posts.index'])
  },
}
export const Filtering = {
  async play({ canvas, userEvent }) {
    const filter = canvas.getByRole('searchbox', { name: 'Filter routes' })
    await userEvent.type(filter, 'post lately')
    await expect(canvas.getByRole('status')).toHaveTextContent('2 of 4')
    await userEvent.type(filter, ' nothing')
    await expect(canvas.getByText('Nothing matches that filter.')).toBeVisible()
    await userEvent.clear(filter)
    await expect(canvas.getByRole('status')).toHaveTextContent(/^$/)
  },
}
export const WithoutAName = {
  args: { label: '' },
  async play({ canvas }) {
    await expect(canvas.getByRole('searchbox', { name: 'Filter' })).toBeVisible()
  },
}
export const OpeningARow = {
  async play({ canvas, userEvent }) {
    const open = spyOn(window, 'open').mockImplementation(fn())
    const cell = canvas.getByText('310')
    await userEvent.keyboard('{Meta>}')
    await userEvent.click(cell)
    await userEvent.keyboard('{/Meta}')
    await expect(open).toHaveBeenCalledWith('/cases/b', '_blank', 'noopener')
    open.mockRestore()

    // Selecting text is not opening the row.
    window.getSelection().selectAllChildren(cell)
    cell.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await expect(where().path).toBe('/')
    window.getSelection().removeAllRanges()

    await userEvent.click(canvas.getByRole('button', { name: 'Hits' }))
    await expect(where().path).toBe('/')
    await userEvent.click(cell)
    await waitFor(() => expect(where().path).toBe('/cases/b'))
  },
}
/** A list with nowhere to go: rows are only read. */
export const Plain = {
  args: { to: undefined, filterable: false, label: '', initialSort: { key: 'name', dir: 'asc' } },
  async play({ canvas, userEvent }) {
    await userEvent.click(canvas.getByText('310'))
    await expect(where().path).toBe('/')
    await expect(canvas.getAllByRole('row')[1]).toHaveTextContent('health')
  },
}
export const DrawnByHand = {
  render: (args) => ({
    components: { DataTable },
    setup: () => ({ args }),
    template: '<DataTable v-bind="args"><template #cell-name="{ row }"><b>{{ row.name }}</b></template><template #cell-hits="{ row }">{{ row.hits ?? "none" }}</template></DataTable>',
  }),
}
export const DrawnByHandAndPlain = { ...DrawnByHand, args: { to: undefined } }
export const Loading = { args: { rows: [], loading: true } }
export const Empty = { args: { rows: [], empty: 'No route was hit.' } }
export const LongText = {
  args: { rows: [{ id: 'a', name: 'SELECT posts.*, users.name AS author FROM posts INNER JOIN users ON users.id = posts.user_id WHERE posts.published = ? ORDER BY posts.created_at DESC', hits: 12, seen: before(5), hit: true }] },
}

const phone = { globals: { viewport: { value: 'mobile1' } } }
const narrow = { ...phone, decorators: [(story) => ({ components: { story: story() }, template: '<story />' })] }
/** One card per row, and a menu in place of the headers, in the words that fit each column. */
export const Phone = {
  ...narrow,
  async play({ canvas, userEvent }) {
    const sort = canvas.getByRole('combobox', { name: 'Sort by' })
    await userEvent.selectOptions(sort, 'Hits: highest first')
    await expect(names(canvas)[0]).toBe('posts.index')
    await userEvent.selectOptions(sort, 'Seen: newest first')
    await expect(names(canvas)[0]).toBe('health')
    await userEvent.selectOptions(sort, 'Route: A to Z')
    await expect(names(canvas)[1]).toBe('orders.store')
    await userEvent.selectOptions(sort, 'Sort: default')
    await expect(names(canvas)[0]).toBe('posts.index')
    await userEvent.click(canvas.getByText('310'))
    await waitFor(() => expect(where().path).toBe('/cases/b'))
  },
}
export const PhonePlain = { ...narrow, args: { to: undefined, columns: columns.slice(0, 1) } }
export const PhoneByHand = { ...narrow, ...DrawnByHand }
export const PhoneByHandAndPlain = { ...narrow, ...DrawnByHandAndPlain }
/** Turning the phone changes the layout where it stands. */
export const Turning = {
  async play({ canvas }) {
    if (!globalThis.__vitest_browser__) return
    const { page } = await import('vitest/browser')
    const size = [window.innerWidth, window.innerHeight]
    await page.viewport(500, 800)
    await waitFor(() => expect(canvas.queryByRole('table')).toBeNull())
    await page.viewport(...size)
    await waitFor(() => expect(canvas.getByRole('table')).toBeVisible())
  },
}
