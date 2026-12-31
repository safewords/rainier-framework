// The build's two entry points, loaded as the page loads them. What jsdom lacks is stood in for.
import { expect, test, vi } from 'vitest'

test('the dashboard is drawn on the server\'s page, at the address it is mounted at', async () => {
  vi.stubGlobal('fetch', vi.fn(() => new Promise(() => {})))
  vi.stubGlobal('scrollTo', () => {})
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} })
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  history.replaceState(null, '', '/lookout/')
  document.body.innerHTML = '<div id="lookout"></div><script type="application/json" id="lookout-config">{"base":"/lookout","api":"/lookout/api"}</script>'
  await import('./main.js')
  await vi.waitFor(() => expect(document.querySelector('#lookout main')).not.toBeNull())
  const links = [...document.querySelectorAll('#lookout a[href^="/"]')].map((a) => a.getAttribute('href'))
  expect(links.length).toBeGreaterThan(0)
  expect(links.every((href) => href.startsWith('/lookout'))).toBe(true)
})

test('the replay script puts rrweb\'s recorder where rum.js looks for it', async () => {
  await import('./replay-recorder.js')
  const { record } = await import('@rrweb/record')
  expect(window.LookoutReplay).toEqual({ record })
  expect(record).toBeTypeOf('function')
})
