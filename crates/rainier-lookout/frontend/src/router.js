import { nextTick } from 'vue'
import { createRouter, START_LOCATION } from 'vue-router'

import { KINDS, TYPES } from './format.js'
import { rangeQuery } from './range.js'
import { titled } from './title.js'
import Dashboard from './views/Dashboard.vue'
import Batches from './views/Batches.vue'
import BatchDetail from './views/BatchDetail.vue'
import Entries from './views/Entries.vue'
import Status from './views/Status.vue'
import Mcp from './views/Mcp.vue'
import Models from './views/Models.vue'
import Issue from './views/Issue.vue'
import Timing from './views/Timing.vue'
import Cases from './views/Cases.vue'
import CaseDetail from './views/CaseDetail.vue'
import Search from './views/Search.vue'
import Session from './views/Session.vue'
import Sessions from './views/Sessions.vue'
import NotFound from './views/NotFound.vue'

const labelOf = (kind) => (KINDS.find((k) => k.key === (kind || 'request')) || { label: 'Recorded work' }).label
const typeOf = (to) => TYPES[to.params.type] || to.params.type

// `title` names the page in the browser's tab until the page knows better
// (`usePageTitle`): text, or text from the route.
export const routes = [
  { path: '/', name: 'dashboard', component: Dashboard, meta: { title: 'Dashboard' } },
  { path: '/batches', name: 'batches', component: Batches, meta: { title: (to) => labelOf(to.query.kind) } },
  { path: '/batches/:id', name: 'batch', component: BatchDetail, props: true, meta: { title: 'Recorded work' } },
  { path: '/entries/:type', name: 'entries', component: Entries, props: true, meta: { title: typeOf } },
  { path: '/status', name: 'status', component: Status, meta: { title: 'Status' } },
  // How to connect an AI client to the application's MCP server.
  { path: '/mcp', name: 'mcp', component: Mcp, meta: { title: 'MCP' } },
  // Every model written, and one model's changes: what made each, and its trace.
  { path: '/models', name: 'models', component: Models, meta: { title: 'Models' } },
  { path: '/models/:model', name: 'model', component: Models, props: true, meta: { title: (to) => `${to.params.model} · Models` } },
  // One family of one type: ?key=<family key>
  // `/issues/:type/:id`; `/issues/:type?key=…`, the earlier form, still works.
  { path: '/issues/:type/:id?', name: 'issue', component: Issue, props: true, meta: { title: typeOf } },
  { path: '/jobs', name: 'jobs', component: Timing, props: { type: 'job' }, meta: { title: 'Jobs' } },
  { path: '/requests', name: 'requests', component: Timing, props: { type: 'request' }, meta: { title: 'Requests' } },
  { path: '/cases', name: 'cases', component: Cases, meta: { title: 'Cases' } },
  { path: '/cases/:id', name: 'case', component: CaseDetail, props: true, meta: { title: 'Case' } },
  // ?q=<text>
  { path: '/search', name: 'search', component: Search, meta: { title: (to) => (to.query.q ? `${to.query.q} · Search` : 'Search') } },
  { path: '/sessions', name: 'sessions', component: Sessions, meta: { title: 'Sessions' } },
  // One request, job, page view or API call, at a path that says which.
  // `/batches/:id` still opens any of them: links already shared, and
  // places that know only the id.
  {
    path: '/:kind(requests|jobs|commands|tasks|other|page-views|api-calls)/:id',
    name: 'item',
    component: BatchDetail,
    props: (route) => ({ id: route.params.id }),
    meta: { title: 'Recorded work' },
  },
  { path: '/sessions/:id', name: 'session', component: Session, props: true, meta: { title: 'Session' } },
  { path: '/:rest(.*)*', name: 'not-found', component: NotFound, meta: { title: 'Nothing here' } },
]

const titleOf = (to) => (typeof to.meta.title === 'function' ? to.meta.title(to) : to.meta.title)

/** The dashboard's router, over whichever history it is given. */
export function createLookoutRouter(history) {
  const router = createRouter({
    history,
    routes,
    scrollBehavior: (to, from, saved) => saved || (to.path === from.path ? false : { top: 0 }),
  })

  // The header's window travels with the viewer. A link that names its own
  // query keeps it; pages that do not read the window leave the keys alone.
  router.beforeEach((to, from) => {
    if (to.query.range || !from.query.range) return
    return {
      path: to.path,
      hash: to.hash,
      query: { ...to.query, ...rangeQuery(from.query) },
      replace: true,
    }
  })

  // A new page says so: in the tab's title, and by moving focus to its
  // heading, which is what a screen reader then reads. A changed query is the
  // same page, so focus stays on the filter that changed it.
  router.afterEach(async (to, from, failure) => {
    if (failure) return
    const moved = to.path !== from.path
    const first = from === START_LOCATION
    if (first || moved || titleOf(to) !== titleOf(from)) document.title = titled(titleOf(to))
    if (first || !moved) return
    await nextTick()
    const heading = document.querySelector('main h1')
    if (!heading) return
    heading.setAttribute('tabindex', '-1')
    heading.focus({ preventScroll: true })
  })

  return router
}
