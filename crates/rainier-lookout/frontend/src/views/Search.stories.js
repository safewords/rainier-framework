import { expect, waitFor, within } from 'storybook/test'
import { never, ok } from '../../.storybook/kit/mockApi.js'
import Search from './Search.vue'
import { cases } from '../test/fixtures/cases.js'
import { mend, outage } from '../test/outage.js'
import { current, where } from '../test/router.js'

/** One word, looked for in everything kept: cases, failures, queries, jobs, calls and requests. */
export default { title: 'Pages/Search', component: Search, parameters: { page: true, route: '/search?q=order' } }

const API = 'GET /_lookout/api'
const status = (canvas) => canvas.getByRole('status')
const done = (canvas) => waitFor(() => expect(status(canvas)).toHaveTextContent(/result/))

export const Default = {
  async play({ canvas, userEvent }) {
    await done(canvas)
    await expect(canvas.getByRole('link', { name: 'Internal: order N is missing' })).toBeVisible()
    await expect(canvas.getAllByRole('link', { name: /order 4897 is missing/ })[0]).toHaveAttribute('href', expect.stringMatching(/^\/issues\/exception\//))
    const box = canvas.getByRole('searchbox')
    await expect(box).toHaveValue('order')
    await userEvent.clear(box)
    await userEvent.type(box, 'SendDigest{Enter}')
    await expect(where().query.q).toBe('SendDigest')
    await waitFor(() => expect(status(canvas)).toHaveTextContent('for “SendDigest”.'))
    await expect(await canvas.findByRole('link', { name: 'Search every request →' })).toHaveAttribute('href', expect.stringContaining('q=SendDigest'))
  },
}
const found = cases()
export const SortingCases = {
  parameters: { api: { [`${API}/cases`]: () => ok({ data: found, next: null }) } },
  async play({ canvas, userEvent }) {
    const table = within(await canvas.findByRole('table', { name: 'Matching cases' }))
    const by = (pick) => [...found].sort((a, b) => (pick(a) < pick(b) ? -1 : 1))
    const RANK = ['low', 'medium', 'high', 'critical']
    for (const [name, pick] of [['Case', (c) => c.title], ['Severity', (c) => RANK.indexOf(c.severity)], ['Status', (c) => c.status], ['Count', (c) => c.occurrences], ['Last occurrence', (c) => c.last_seen]]) {
      await userEvent.click(table.getByRole('button', { name }))
      const row = table.getAllByRole('row')[1]
      const up = table.getByRole('columnheader', { name }).getAttribute('aria-sort') === 'ascending'
      await expect(pick(found.find((c) => row.textContent.includes(c.title)))).toBe(pick(by(pick).at(up ? 0 : -1)))
    }
  },
}
export const NothingAsked = {
  parameters: { route: '/search' },
  async play({ canvas, userEvent }) {
    await expect(canvas.getByText('Type something to search for.')).toBeVisible()
    await expect(status(canvas)).toBeEmptyDOMElement()
    // Only spaces is nothing asked too.
    await userEvent.type(canvas.getByRole('searchbox'), '  {Enter}')
    await expect(where().query).toEqual({})
  },
}
export const NothingFound = {
  parameters: { route: '/search?q=nowhere' },
  async play({ canvas }) {
    await waitFor(() => expect(status(canvas)).toHaveTextContent('0 results for “nowhere”.'))
    await expect(canvas.getByText('No cases match.')).toBeVisible()
    await expect(canvas.getByText('No requests, jobs or page views match.')).toBeVisible()
  },
}
export const Loading = {
  parameters: { api: { [`${API}/cases`]: never } },
  async play({ canvas }) {
    await expect(status(canvas)).toHaveTextContent('Searching for “order”…')
  },
}
/** What could be searched is shown; what could not says so, rather than "no matches". */
export const PartlyFailed = {
  ...outage(`${API}/cases`, `${API}/entries/:type`, `${API}/batches`),
  parameters: { route: '/search?q=posts', api: outage(`${API}/cases`, `${API}/batches`).parameters.api },
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(status(canvas)).toHaveTextContent('2 lists could not be searched.'))
    await expect(canvas.getByText('Could not search the cases.')).toBeVisible()
    await expect(canvas.queryByText('No cases match.')).toBeNull()
    mend()
    await userEvent.click(canvas.getAllByRole('button', { name: 'Try again' })[0])
    await waitFor(() => expect(canvas.queryByRole('alert')).toBeNull())
  },
}
export const Failed = {
  ...outage(`${API}/entries/:type`),
  async play({ canvas }) {
    await expect(await canvas.findByText('Could not search the queries.')).toBeVisible()
    await expect(status(canvas)).toHaveTextContent('4 lists could not be searched.')
  },
}
/** The answer for the word before is late, and is dropped. */
export const SlowAnswer = {
  parameters: {
    api: {
      [`${API}/cases`]: async ({ query }) => {
        if (query.q === 'order') await new Promise((resolve) => setTimeout(resolve, 400))
        return ok({ data: [], next: null })
      },
    },
  },
  async play({ canvas }) {
    await current.router.replace('/search?q=nowhere')
    await waitFor(() => expect(status(canvas)).toHaveTextContent('0 results for “nowhere”.'))
    await new Promise((resolve) => setTimeout(resolve, 500))
    await expect(status(canvas)).toHaveTextContent('0 results for “nowhere”.')
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
