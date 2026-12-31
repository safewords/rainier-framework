import { expect, waitFor, within } from 'storybook/test'
import { fail, never, ok, raw, requests } from '../../.storybook/kit/mockApi.js'
import { sockets } from '../../.storybook/kit/mockSocket.js'
import CaseDetail from './CaseDetail.vue'
import { entries } from '../test/fixtures/api.js'
import { cases, kase, oldCase } from '../test/fixtures/cases.js'
import { before } from '../test/fixtures/time.js'
import { mend, outage } from '../test/outage.js'

const [, critical, ignored] = cases()

/** One failure: where, whom it hit, and what was done about it. */
export default { title: 'Pages/One case', component: CaseDetail, args: { id: kase().id }, parameters: { page: true, route: `/cases/${kase().id}` } }

const API = 'GET /_lookout/api'
const ONE = `${API}/cases/:id`
const ACT = 'POST /_lookout/api/cases/:id'
const heading = (canvas) => canvas.getByRole('heading', { level: 1 })
const loaded = (canvas) => waitFor(() => expect(heading(canvas)).toHaveTextContent('Internal: order N is missing'))
const posted = () => requests.filter((r) => r.method === 'POST')

let now = null
/** A case that changes as it is acted on, as the server's does. */
const acting = (refuse = () => false) => ({
  beforeEach: () => void (now = kase()),
  parameters: {
    api: {
      [ONE]: () => ok({ data: now }),
      [ACT]: ({ body }) => {
        if (refuse(body)) return fail(422, 'The note is too long.', { note: ['The note may not be longer than 2000 characters.'] })
        const { action, severity, note } = body
        if (action === 'severity') now = { ...now, severity, severity_pinned: true }
        else now = { ...now, status: { resolve: 'resolved', ignore: 'ignored', reopen: 'open' }[action], history: [...now.history, { at: before(0), action: { resolve: 'resolved', ignore: 'ignored', reopen: 'reopened' }[action], note }] }
        return ok({ data: now })
      },
    },
  },
})

export const Default = {
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await expect(document.title).toBe('Internal: order N is missing · Cases · Lookout')
    await expect(await canvas.findByRole('slider', { name: 'Occurrences: read the values' })).toBeVisible()
    await expect(canvas.getByText('user 77')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'first occurrence →' })).toBeVisible()
    const rows = within(await canvas.findByRole('table', { name: 'occurrences' }))
    const { length } = rows.getAllByRole('row')
    // By where it happened, though only its start is on the page.
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Filter occurrences' }), entries('exception')[0].batch_id)
    await expect(rows.getAllByRole('row').length).toBeLessThanOrEqual(length)
    await expect(rows.getAllByText(entries('exception')[0].batch_id.slice(0, 8))[0]).toBeVisible()
    await userEvent.type(canvas.getByRole('searchbox', { name: 'Filter occurrences' }), ' nothing')
    await expect(canvas.getByText('Nothing matches that filter.')).toBeVisible()
  },
}
export const Resolving = {
  ...acting(),
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve' }))
    const note = canvas.getByRole('textbox', { name: 'What fixed it? (optional)' })
    await expect(note).toHaveFocus()
    await userEvent.type(note, ' Checked the order first. {Enter}')
    await expect(await canvas.findByText('Checked the order first.')).toBeVisible()
    await expect(posted()[0].body).toEqual({ action: 'resolve', note: 'Checked the order first.' })
    // The button that was pressed is gone; focus is on the one that undoes it.
    const reopen = canvas.getByRole('button', { name: 'Reopen' })
    await waitFor(() => expect(reopen).toHaveFocus())
    await userEvent.keyboard('{Enter}')
    await waitFor(() => expect(canvas.getByRole('button', { name: 'Resolve' })).toHaveFocus())
    await expect(canvas.queryByRole('button', { name: 'Reopen' })).toBeNull()
  },
}
export const Ignoring = {
  ...acting(),
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    const button = canvas.getByRole('button', { name: 'Ignore' })
    await userEvent.click(button)
    await userEvent.keyboard('Never mind{Escape}')
    await expect(canvas.queryByRole('textbox', { name: /Why ignore it/ })).toBeNull()
    await expect(button).toHaveFocus()
    await expect(posted()).toHaveLength(0)
    await userEvent.click(button)
    await expect(canvas.getByRole('textbox', { name: 'Why ignore it? (optional)' })).toHaveValue('')
    await userEvent.click(canvas.getByRole('button', { name: 'Cancel' }))
    await userEvent.click(button)
    await userEvent.click(canvas.getByRole('button', { name: 'Ignore case' }))
    await waitFor(() => expect(canvas.queryByRole('button', { name: 'Ignore' })).toBeNull())
    await expect(posted()[0].body).toEqual({ action: 'ignore' })
  },
}
export const Severity = {
  ...acting(),
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await userEvent.selectOptions(canvas.getByRole('combobox', { name: 'Severity' }), 'low')
    await expect(await canvas.findByText('set by hand')).toBeVisible()
    await expect(posted()[0].body).toEqual({ action: 'severity', severity: 'low' })
  },
}
/** Refused: what was typed is still there, and the choice goes back to what the case still is. */
export const Refused = {
  ...acting(() => true),
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve' }))
    await userEvent.keyboard('A long note{Enter}')
    await expect(await canvas.findByText('That was not saved.')).toBeVisible()
    await expect(canvas.getByText('The note may not be longer than 2000 characters.')).toBeVisible()
    await expect(canvas.getByRole('textbox', { name: /What fixed it/ })).toHaveValue('A long note')
    await userEvent.click(canvas.getByRole('button', { name: 'Cancel' }))
    const severity = canvas.getByRole('combobox', { name: 'Severity' })
    await userEvent.selectOptions(severity, 'low')
    await waitFor(() => expect(severity).toHaveValue('high'))
  },
}
export const ReopenRefused = {
  args: { id: ignored.id },
  parameters: { api: { [ACT]: () => raw(500, '') } },
  async play({ canvas, userEvent }) {
    const reopen = await canvas.findByRole('button', { name: 'Reopen' })
    await userEvent.click(reopen)
    await expect(await canvas.findByText('That was not saved.')).toBeVisible()
    await expect(reopen).toBeVisible()
  },
}
/** While one change is on its way, no other is sent. */
export const Saving = {
  parameters: { api: { [ACT]: never } },
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve' }))
    await userEvent.keyboard('{Enter}{Enter}')
    await waitFor(() => expect(canvas.getByRole('button', { name: 'Resolve case' })).toHaveAttribute('aria-disabled', 'true'))
    canvas.getByRole('button', { name: 'Ignore' }).focus()
    await userEvent.keyboard('{Enter}')
    await expect(canvas.getByRole('button', { name: 'Resolve case' })).toBeVisible()
    await waitFor(() => expect(posted()).toHaveLength(1))
  },
}
export const WithAPast = {
  parameters: { api: { [ONE]: () => ok({ data: oldCase() }) } },
  async play({ canvas }) {
    await loaded(canvas)
    await expect(canvas.getByText('regressed ×1')).toBeVisible()
    await expect(canvas.getByText('Fixed by checking the order first.')).toBeVisible()
    // Newest first, and something this version has no word for is said as it is.
    await expect(canvas.getAllByRole('listitem').at(-6)).toHaveTextContent('merged')
  },
}
/** From a job, with nobody signed in, and its requests pruned. */
export const LittleKept = {
  args: { id: critical.id },
  parameters: { api: { [ONE]: () => ok({ data: { ...critical, failure_kind: null, sources: [], recent_batches: [], first_batch_id: '' } }), [`${API}/entries/:type`]: () => ok({ data: [], next: null }) } },
  async play({ canvas }) {
    await expect(await canvas.findByText('No occurrences kept. They may have been pruned.')).toBeVisible()
    await expect(canvas.getByText('No signed-in user was affected.')).toBeVisible()
    await expect(canvas.queryByText('Recent occurrences')).toBeNull()
  },
}
export const OlderOnes = {
  parameters: {
    api: {
      [`${API}/entries/:type`]: ({ query }) => {
        const [first, second] = entries('exception')
        return ok(query.before ? { data: [{ ...second, id: 'old' }], next: null } : { data: [first], next: { before: before(500) } })
      },
    },
  },
  async play({ canvas, userEvent }) {
    await userEvent.click(await canvas.findByRole('button', { name: 'Load older' }))
    await waitFor(() => expect(canvas.queryByRole('button', { name: 'Load older' })).toBeNull())
  },
}
/** Somebody else resolves it while it is open here. */
export const Live = {
  beforeEach: () => void (now = kase()),
  parameters: { live: true, api: { [ONE]: () => ok({ data: now }) } },
  async play({ canvas }) {
    await loaded(canvas)
    now = kase({ status: 'resolved' })
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await expect(await canvas.findByRole('button', { name: 'Reopen' })).toBeVisible()
  },
}
/** A note being written is left alone. */
export const LiveWhileWriting = {
  beforeEach: () => void (now = kase()),
  parameters: { live: true, api: { [ONE]: () => ok({ data: now }) } },
  async play({ canvas, userEvent }) {
    await loaded(canvas)
    await userEvent.click(canvas.getByRole('button', { name: 'Resolve' }))
    now = kase({ status: 'resolved' })
    const asked = requests.length
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await new Promise((resolve) => setTimeout(resolve, 300))
    await expect(requests).toHaveLength(asked)
    await expect(canvas.getByRole('textbox', { name: /What fixed it/ })).toHaveFocus()
  },
}
export const Loading = { parameters: { api: { [ONE]: never } } }
export const RestLoading = { parameters: { api: { [`${API}/series/:type`]: never, [`${API}/entries/:type`]: never } } }
export const Gone = {
  args: { id: '0000000000000000' },
  async play({ canvas }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('No such case'))
    await expect(canvas.getByText(/may have been pruned/)).toBeVisible()
  },
}
export const Failed = {
  ...outage(ONE, `${API}/series/:type`, `${API}/entries/:type`),
  parameters: { live: true, ...outage(ONE, `${API}/series/:type`, `${API}/entries/:type`).parameters },
  async play({ canvas, userEvent }) {
    await waitFor(() => expect(heading(canvas)).toHaveTextContent('Could not load this case'))
    // A refresh that fails too asks for nothing about a case it does not have.
    const asked = requests.length
    sockets.at(-1).receive({ id: 'new' }, 'batch')
    await waitFor(() => expect(requests).toHaveLength(asked + 1))
    await expect(heading(canvas)).toHaveTextContent('Could not load this case')
    mend()
    await userEvent.click(canvas.getByRole('button', { name: 'Try again' }))
    await loaded(canvas)
    await expect(await canvas.findByRole('slider', { name: 'Occurrences: read the values' })).toBeVisible()
  },
}
export const RestFailed = {
  ...outage(`${API}/series/:type`, `${API}/entries/:type`),
  async play({ canvas, userEvent }) {
    await expect(await canvas.findByText('Could not load these numbers.')).toBeVisible()
    await expect(await canvas.findByText('Could not load the occurrences.')).toBeVisible()
    mend()
    for (const button of canvas.getAllByRole('button', { name: 'Try again' })) await userEvent.click(button)
    await expect(await canvas.findByRole('slider', { name: 'Occurrences: read the values' })).toBeVisible()
    await waitFor(() => expect(canvas.queryByRole('alert')).toBeNull())
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
