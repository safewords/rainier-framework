import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { createMemoryHistory } from 'vue-router'
import { nextTick } from 'vue'
import { createLookoutRouter } from './router.js'

let router
beforeEach(() => {
  document.body.innerHTML = '<main><h1>Page</h1></main><button>Elsewhere</button>'
  document.title = ''
  vi.stubGlobal('scrollTo', vi.fn())
  router = createLookoutRouter(createMemoryHistory())
})
afterEach(() => (document.body.innerHTML = ''))
const heading = () => document.querySelector('h1')

test.each([
  ['/', 'Dashboard'],
  ['/batches', 'Requests'],
  ['/batches?kind=job', 'Jobs'],
  ['/batches?kind=ritual', 'Recorded work'],
  ['/entries/query', 'Queries'],
  ['/entries/weather', 'weather'],
  ['/models/Post', 'Post · Models'],
  ['/search', 'Search'],
  ['/search?q=order', 'order · Search'],
  ['/no/such/page', 'Nothing here'],
])('%s is called %s', async (path, title) => {
  await router.push(path)
  expect(document.title).toBe(`${title} · Lookout`)
})

test('a new page takes the focus to its heading; the first page and a filter do not', async () => {
  await router.push('/batches?kind=request')
  await nextTick()
  expect(document.activeElement).toBe(document.body)
  await router.push('/batches?kind=request&q=x')
  await nextTick()
  expect(document.activeElement).toBe(document.body)
  await router.push('/cases')
  await nextTick()
  expect(document.activeElement).toBe(heading())
  document.querySelector('main').remove()
  await router.push('/status')
  expect(router.currentRoute.value.name).toBe('status')
})

test('a filter that renames the page renames the tab, and no other filter does', async () => {
  await router.push('/batches?kind=request')
  document.title = 'Named by the page'
  await router.push('/batches?kind=request&q=x')
  expect(document.title).toBe('Named by the page')
  await router.push('/batches?kind=job')
  expect(document.title).toBe('Jobs · Lookout')
  // Already there: nothing moved.
  document.title = 'Named by the page'
  await router.push('/batches?kind=job')
  expect(document.title).toBe('Named by the page')
})

test('the window travels, and Back still goes back one page', async () => {
  await router.push('/status?range=7d')
  await router.push('/cases')
  expect(router.currentRoute.value.fullPath).toBe('/cases?range=7d')
  await router.push({ path: '/requests', query: { range: '1h' }, hash: '#top' })
  expect(router.currentRoute.value.query).toEqual({ range: '1h' })
  router.back()
  await new Promise((resolve) => setTimeout(resolve))
  expect(router.currentRoute.value.fullPath).toBe('/cases?range=7d')
  router.back()
  await new Promise((resolve) => setTimeout(resolve))
  expect(router.currentRoute.value.fullPath).toBe('/status?range=7d')
})

test('a new page starts at the top; a filter, or Back, stays where it was', () => {
  const { scrollBehavior } = router.options
  expect(scrollBehavior({ path: '/a' }, { path: '/b' }, null)).toEqual({ top: 0 })
  expect(scrollBehavior({ path: '/a' }, { path: '/a' }, null)).toBe(false)
  expect(scrollBehavior({ path: '/a' }, { path: '/b' }, { top: 40 })).toEqual({ top: 40 })
})
