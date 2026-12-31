import { expect, within } from 'storybook/test'
import { never, ok } from '../../.storybook/kit/mockApi.js'
import Entries from './Entries.vue'
import { entries } from '../test/fixtures/api.js'
import { slowRequest } from '../test/fixtures/batches.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'
import { where } from '../test/router.js'

/** Every recorded thing of one type, whatever it happened in. The columns are the type's own. */
export default {
  title: 'Pages/Entries',
  component: Entries,
  args: { type: 'query' },
  argTypes: { type: { control: 'select', options: ['query', 'cache', 'http_client', 'job', 'mail', 'exception', 'log', 'n_plus_one', 'slow', 'notification'] } },
  parameters: { page: true },
}

const GET = 'GET /_lookout/api/entries/:type'
const heads = (canvas) => canvas.getAllByRole('columnheader').map((th) => th.textContent.trim().replace(/[↑↓]$/, '').trim())
const tile = (canvas, label) => canvas.getByText(label, { selector: '.lk-th' }).nextElementSibling
const table = async (canvas, name) => within(await canvas.findByRole('table', { name }))

export const Default = {
  async play({ canvas, userEvent }) {
    await canvas.findByRole('table', { name: 'Queries' })
    await expect(heads(canvas)).toEqual(['SQL', 'Flags', 'Duration', 'Ran in', 'When'])
    await expect(tile(canvas, 'Slow')).toHaveTextContent('1')
    await expect(tile(canvas, 'In an N+1')).toHaveTextContent('3')
    // The filter reads what is behind a badge or a shortened id too.
    const filter = canvas.getByRole('searchbox')
    await userEvent.type(filter, 'slow')
    await expect(canvas.getAllByRole('row')).toHaveLength(2)
    await userEvent.clear(filter)
    await userEvent.type(filter, entries('query')[0].batch_id)
    await expect(canvas.getAllByRole('row').length).toBeGreaterThan(1)
  },
}
export const Cache = {
  args: { type: 'cache' },
  async play({ canvas }) {
    const rows = await table(canvas, 'Cache')
    await expect(rows.getByText('posts:1')).toBeVisible()
    await expect(rows.getByText('hit')).toBeVisible()
    await expect(rows.getByText('miss')).toBeVisible()
    await expect(tile(canvas, 'Hit rate')).toHaveTextContent('50%')
  },
}
/** Only writes: there is no rate to give, and it is not 0%. */
export const CacheWritesOnly = {
  args: { type: 'cache' },
  parameters: { api: { [GET]: () => ok({ data: [entries('cache')[2]], next: null }) } },
  async play({ canvas }) {
    await canvas.findByRole('table', { name: 'Cache' })
    await expect(tile(canvas, 'Hit rate')).toHaveTextContent('—')
  },
}
export const OutgoingHttp = {
  args: { type: 'http_client' },
  async play({ canvas }) {
    const rows = await table(canvas, 'Outgoing HTTP')
    await expect(rows.getByText('200')).toBeVisible()
    await expect(rows.getByText('failed')).toBeVisible()
  },
}
export const Jobs = {
  args: { type: 'job' },
  async play({ canvas }) {
    const rows = await table(canvas, 'Queued jobs')
    await expect(rows.getByText('timed out')).toBeVisible()
    await expect(rows.getByText('queued')).toBeVisible()
    await expect(tile(canvas, 'Failed')).toHaveTextContent('1')
  },
}
export const Mail = {
  args: { type: 'mail' },
  async play({ canvas }) {
    await expect((await table(canvas, 'Mail')).getByText('to 2 recipients')).toBeVisible()
  },
}
export const Logs = {
  args: { type: 'log' },
  async play({ canvas }) {
    const rows = await table(canvas, 'Logs')
    await expect(rows.getByText('ERROR')).toBeVisible()
    await expect(rows.getByText('no level')).toBeVisible()
  },
}
export const NPlusOne = {
  args: { type: 'n_plus_one' },
  async play({ canvas }) {
    const rows = await table(canvas, 'N+1 queries')
    await expect(rows.getByText('12')).toBeVisible()
    await expect(rows.getByText('9.00 ms')).toBeVisible()
  },
}
/** Slow work of several kinds, and one kind at a time. */
export const Slow = {
  args: { type: 'slow' },
  parameters: {
    api: {
      [GET]: () => {
        const slow = slowRequest().entries.find((e) => e.type === 'slow')
        const other = { ...slow, id: 'slow-job', content: { ...slow.content, entry_type: 'job', family: 'SendDigest', threshold_ms: 1000 } }
        return ok({ data: [slow, other, { ...other, id: 'slow-job-2' }, { ...slow, id: 'slow-weather', content: { ...slow.content, entry_type: 'weather' } }], next: null })
      },
    },
  },
  async play({ canvas, userEvent }) {
    const rows = await table(canvas, 'Slow')
    await expect(rows.getAllByText('100 ms')).toHaveLength(2)
    await userEvent.selectOptions(canvas.getByRole('combobox', { name: 'Filter by type' }), 'Queued jobs')
    await expect(rows.queryByText('100 ms')).toBeNull()
    await expect(canvas.getByRole('option', { name: 'weather' })).toBeInTheDocument()
    await expect(rows.getAllByText('SendDigest')).toHaveLength(2)
  },
}
/** The same failure many times over is one line in the group, and every occurrence is below. */
export const Exceptions = {
  args: { type: 'exception' },
  async play({ canvas, userEvent }) {
    const groups = await table(canvas, 'Grouped exceptions')
    await expect(groups.getAllByRole('row')[1]).toHaveTextContent('2')
    await expect(groups.getAllByText('Internal')).toHaveLength(1)
    await expect((await table(canvas, 'Exceptions')).getAllByText('Internal')).toHaveLength(2)
    await userEvent.click(groups.getByRole('link', { name: /order 4897 is missing/ }))
    await expect(where().name).toBe('issue')
  },
}
/** A type with no columns of its own, and one this version does not know. */
export const Notifications = {
  args: { type: 'notification' },
  async play({ canvas }) {
    await canvas.findByRole('table', { name: 'Notifications' })
    await expect(heads(canvas)).toEqual(['Summary', 'Detail', 'Duration', 'When'])
  },
}
export const UnknownType = {
  args: { type: 'weather' },
  parameters: { api: { [GET]: () => ok({ data: [{ ...entries('mail')[1], type: 'weather', summary: 'rain' }], next: null }) } },
  async play({ canvas }) {
    await expect(canvas.getByRole('heading', { level: 1 })).toHaveTextContent('weather')
    await expect(await canvas.findByText('rain')).toBeVisible()
  },
}
export const OlderOnes = {
  parameters: {
    api: {
      [GET]: ({ query }) => {
        const [first, second] = entries('query')
        return ok(query.before ? { data: [{ ...second, summary: 'SELECT 1' }], next: null } : { data: [first], next: { before: before(500) } })
      },
    },
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: 'Load older' }))
    await expect(await canvas.findByText('SELECT 1')).toBeVisible()
    await expect(tile(canvas, 'Shown')).toHaveTextContent('2')
  },
}
export const Empty = {
  parameters: { api: { [GET]: () => ok({ data: [], next: null }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('No queries recorded.')).toBeVisible()
  },
}
export const Loading = { parameters: { api: { [GET]: never } } }
export const Failed = {
  ...outage(GET),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load the queries.')).toBeVisible()
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await expect(await canvas.findByRole('table', { name: 'Queries' })).toBeVisible()
  },
}
export const Phone = { args: { type: 'exception' }, globals: { viewport: { value: 'mobile1' } } }
