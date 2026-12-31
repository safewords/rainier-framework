import { expect, waitFor, within } from 'storybook/test'
import { never, ok, raw, requests } from '../.storybook/kit/mockApi.js'
import { sockets } from '../.storybook/kit/mockSocket.js'
import { realUser } from '../.storybook/kit/user.js'
import App from './App.vue'
import { command, summary } from './test/fixtures/batches.js'
import { before } from './test/fixtures/time.js'
import { current, where } from './test/router.js'

/** Lookout as a whole: the header with its window, Live and Clear, the menu, and the page inside. */
export default { title: 'App/Lookout', component: App, parameters: { route: '/status', layout: 'fullscreen' } }

const CLEAR = 'DELETE /_lookout/api/batches'
const phone = { globals: { viewport: { value: 'mobile1' } } }
const page = (canvas, name) => canvas.findByRole('heading', { level: 1, name })
const within5s = { timeout: 5000 }

export const Default = {
  async play({ canvas, userEvent }) {
    await expect(await page(canvas, 'Status')).toBeVisible()
    await expect(canvas.getByRole('link', { name: 'Status' })).toHaveAttribute('aria-current', 'page')
    await expect(canvas.getByText('staging')).toBeVisible()
    await userEvent.click(canvas.getByRole('link', { name: 'Commands' }))
    // The new page says so: in the tab's title, and to a screen reader.
    await waitFor(async () => expect(await page(canvas, 'Commands')).toHaveFocus())
    await expect(document.title).toBe('Commands · Lookout')
    const menu = within(canvas.getByRole('navigation', { name: 'Lookout' }))
    await expect(menu.getByRole('link', { current: 'page' })).toHaveTextContent('Commands')
  },
}
/** How long ago something was keeps counting while the page is open. */
export const AgesCount = {
  parameters: { route: '/batches?kind=command', api: { 'GET /_lookout/api/batches': () => ok({ data: [{ ...summary(command()), started_at: before(20) }], next: null }) } },
  async play({ canvas }) {
    const age = await canvas.findByText(/^2\ds ago$/)
    const first = age.textContent
    await waitFor(() => expect(age).not.toHaveTextContent(first), within5s)
    await expect(age).toHaveTextContent(/^[23]\ds ago$/)
  },
}
/** Links shared before pages had an address of their own still open, and one family after another in the same page is a new page. */
export const OldLinks = {
  parameters: { route: '/batches' },
  async play({ canvas }) {
    const menu = within(canvas.getByRole('navigation', { name: 'Lookout' }))
    await expect(menu.getAllByRole('link', { current: 'page' }).map((a) => a.textContent.trim())).toContain('Requests')
    await current.router.push('/issues/request?key=posts.index')
    await expect(await page(canvas, 'posts.index')).toBeVisible()
    await current.router.push('/issues/request?key=orders.store')
    await expect(await page(canvas, 'orders.store')).toBeVisible()
    await current.router.push('/requests/0193a001-slow-request')
    await expect(await page(canvas, /GET \/posts/)).toBeVisible()
  },
}
/** The window in the header is every page's, and travels from one to the next. */
export const AnotherWindow = {
  parameters: { route: '/batches?kind=request&q=posts' },
  async play({ canvas, userEvent }) {
    const last7 = canvas.getByRole('button', { name: '7d: last 7 days' })
    await userEvent.click(last7)
    await expect(where().query).toEqual({ kind: 'request', q: 'posts', range: '7d' })
    await waitFor(() => expect(last7).toHaveAttribute('aria-pressed', 'true'))
    await userEvent.click(canvas.getByRole('link', { name: 'Cases' }))
    await expect(where().query).toEqual({ range: '7d' })
  },
}
export const CustomWindow = {
  parameters: { route: '/status?range=custom&from=2026-03-02&to=2026-03-04' },
  async play({ canvas, userEvent }) {
    await expect(canvas.getByText('Mar 2 – Mar 4')).toBeVisible()
    const picker = canvas.getByRole('button', { name: 'Custom date range' })
    const dialog = () => within(canvas.getByRole('dialog'))
    await userEvent.click(picker)
    await userEvent.click(dialog().getByRole('button', { name: /March 10/ }))
    await userEvent.click(dialog().getByRole('button', { name: /March 12/ }))
    await userEvent.click(dialog().getByRole('button', { name: 'Apply' }))
    await expect(where().query).toEqual({ range: 'custom', from: '2026-03-10', to: '2026-03-12' })
    await userEvent.click(picker)
    await userEvent.click(dialog().getByRole('button', { name: 'Clear' }))
    await expect(where().query).toEqual({ range: '24h' })
  },
}
export const Searching = {
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    await userEvent.keyboard('/')
    const box = canvas.getByRole('searchbox', { name: 'Search Lookout' })
    await expect(box).toHaveFocus()
    // In the box it is a letter like any other.
    await userEvent.keyboard('/{Escape}')
    await expect(box).toHaveValue('/')
    await expect(box).not.toHaveFocus()
    await userEvent.keyboard('{Control>}/{/Control}x')
    await expect(box).not.toHaveFocus()
    await userEvent.clear(box)
    await userEvent.type(box, '  {Enter}')
    await expect(where().name).toBe('status')
    await userEvent.type(box, 'orders{Enter}')
    await expect(where()).toMatchObject({ name: 'search', query: { q: 'orders' } })
    await expect(await page(canvas, 'Search')).toBeVisible()
    await expect(box).toHaveValue('orders')
    await current.router.push('/search')
    await waitFor(() => expect(box).toHaveValue(''))
  },
}
/** Live is this browser's to choose, and is remembered. */
export const Live = {
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    const live = canvas.getByRole('button', { name: 'Live' })
    await expect(live).toHaveAttribute('aria-pressed', 'false')
    await userEvent.click(live)
    await waitFor(() => expect(live).toHaveAttribute('title', expect.stringContaining('as they are stored')))
    await expect(localStorage.getItem('lookout.live')).toBe('1')
    // The stream breaks: it keeps going, by asking.
    sockets.at(-1).drop()
    await waitFor(() => expect(live).toHaveAttribute('title', expect.stringContaining('every few seconds')))
    await userEvent.click(live)
    await expect(live).toHaveAttribute('aria-pressed', 'false')
  },
}

export const Clearing = {
  parameters: { api: { [CLEAR]: () => ({ status: 204, body: null }) } },
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    await userEvent.click(canvas.getByRole('button', { name: 'Clear' }))
    const asked = requests.filter((r) => r.path.endsWith('/status')).length
    await userEvent.click(canvas.getByRole('button', { name: 'Delete everything' }))
    await expect(await canvas.findByText('Everything recorded was deleted.')).toBeVisible()
    // The page is loaded again, and the next one does not repeat what was said.
    await waitFor(() => expect(requests.filter((r) => r.path.endsWith('/status'))).toHaveLength(asked + 1))
    await userEvent.click(canvas.getByRole('link', { name: 'MCP' }))
    await waitFor(() => expect(canvas.queryByText('Everything recorded was deleted.')).toBeNull())
  },
}
/** Escape changes nothing, and the search shortcut waits for the question. */
export const NotClearing = {
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    const user = await realUser()
    const clear = canvas.getByRole('button', { name: 'Clear' })
    await userEvent.click(clear)
    await expect(canvas.getByRole('button', { name: 'Cancel' })).toHaveFocus()
    await user.keyboard('/')
    await expect(canvas.getByRole('button', { name: 'Cancel' })).toHaveFocus()
    await user.keyboard('{Escape}')
    await waitFor(() => expect(canvas.queryByRole('dialog')).toBeNull())
    await expect(clear).toHaveFocus()
    await expect(requests.filter((r) => r.method === 'DELETE')).toHaveLength(0)
  },
}
export const ClearingFailed = {
  parameters: { api: { [CLEAR]: () => raw(500, '') } },
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    await userEvent.click(canvas.getByRole('button', { name: 'Clear' }))
    await userEvent.click(canvas.getByRole('button', { name: 'Delete everything' }))
    await expect(await canvas.findByText(/^Nothing was deleted\./)).toBeVisible()
    await expect(canvas.queryByRole('dialog')).toBeNull()
  },
}
export const ClearingNow = {
  parameters: { api: { [CLEAR]: never } },
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    await userEvent.click(canvas.getByRole('button', { name: 'Clear' }))
    await userEvent.click(canvas.getByRole('button', { name: 'Delete everything' }))
    await expect(await canvas.findByRole('button', { name: 'Deleting…' })).toHaveAttribute('aria-disabled', 'true')
  },
}
/** No environment and no store named by the server. */
export const Bare = {
  parameters: { config: { environment: '', store: '' } },
  async play({ canvas }) {
    await page(canvas, 'Status')
    await expect(canvas.queryByText(/store:/)).toBeNull()
  },
}

export const Phone = {
  ...phone,
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    const menu = canvas.getByRole('button', { name: 'Menu' })
    await expect(canvas.queryByRole('navigation')).toBeNull()
    await userEvent.click(menu)
    await expect(menu).toHaveAttribute('aria-expanded', 'true')
    const link = await canvas.findByRole('link', { name: 'Queries' })
    link.focus()
    await userEvent.keyboard('{Escape}')
    await expect(menu).toHaveFocus()
    await expect(menu).toHaveAttribute('aria-expanded', 'false')
    await userEvent.click(menu)
    await userEvent.click(await canvas.findByRole('link', { name: 'Queries' }))
    await waitFor(() => expect(menu).toHaveAttribute('aria-expanded', 'false'))
    await expect(where().params.type).toBe('query')
  },
}
export const PhoneMenuOpen = {
  ...phone,
  async play({ canvas, canvasElement, userEvent }) {
    await page(canvas, 'Status')
    await userEvent.click(canvas.getByRole('button', { name: 'Menu' }))
    // The page behind it closes it.
    await userEvent.click(canvasElement.querySelector('.fixed.inset-0'))
    await expect(canvas.getByRole('button', { name: 'Menu' })).toHaveAttribute('aria-expanded', 'false')
    await userEvent.click(canvas.getByRole('button', { name: 'Menu' }))
  },
}
export const PhoneSearch = {
  ...phone,
  async play({ canvas, userEvent }) {
    await page(canvas, 'Status')
    const button = canvas.getByRole('button', { name: 'Search' })
    await userEvent.click(button)
    await waitFor(() => expect(canvas.getByRole('searchbox', { name: 'Search Lookout' })).toHaveFocus())
    await userEvent.keyboard('{Escape}')
    await expect(button).toHaveFocus()
    await expect(canvas.queryByRole('searchbox', { name: 'Search Lookout' })).toBeNull()
    await userEvent.click(button)
    await userEvent.click(button)
    await expect(canvas.queryByRole('searchbox', { name: 'Search Lookout' })).toBeNull()
    await userEvent.click(button)
    await waitFor(() => expect(canvas.getByRole('searchbox', { name: 'Search Lookout' })).toHaveFocus())
    await userEvent.keyboard('orders{Enter}')
    await waitFor(() => expect(where().query.q).toBe('orders'), within5s)
    await expect(await page(canvas, 'Search')).toBeVisible()
  },
}
/** The whole dashboard inside it, on a phone. */
export const PhoneDashboard = { ...phone, parameters: { route: '/' } }
export const Whole = {
  parameters: { route: '/', api: { 'GET /_lookout/api/insights': () => ok({ data: [], enabled: true }) } },
}
