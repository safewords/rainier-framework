// These three first: they take over fetch and EventSource, and write what the
// server writes into the page, before anything of the app's loads.
import { apiSettled, unhandledRequests, useApi } from './kit/mockApi.js'
import { resetSockets } from './kit/mockSocket.js'
import { SHELL } from '../src/test/shell.js'

import '../src/style.css'
import { setup } from '@storybook/vue3-vite'
import { ref } from 'vue'
import { createMemoryHistory } from 'vue-router'
import { ACCESSIBILITY, checkStory, watchForProblems } from './kit/checks.js'
import { config } from '../src/config.js'
import { createStream } from '../src/live.js'
import { createLookoutRouter } from '../src/router.js'
import { handlers } from '../src/test/fixtures/api.js'
import { current } from '../src/test/router.js'

setup(async (app, { parameters }) => {
  watchForProblems(app)
  const router = createLookoutRouter(createMemoryHistory())
  await router.replace(parameters.route ?? '/')
  app.use(router)
  // What App.vue gives every page. `live: true` is the header's Live switch.
  const live = ref(parameters.live ?? false)
  app.provide('live', live)
  app.provide('stream', createStream(live))
  app.provide('now', ref(Date.now()))
  Object.assign(current, { router, live })
})

/** @type { import('@storybook/vue3-vite').Preview } */
export default {
  tags: ['autodocs'],
  parameters: {
    controls: { expanded: true, matchers: { color: /(background|color)$/i } },
    backgrounds: { disable: true },
    a11y: ACCESSIBILITY,
    api: handlers,
    options: { storySort: { order: ['Guide', 'App', 'Pages', 'Charts', 'Tables', 'Work', 'Parts'] } },
  },
  decorators: [
    // A page is drawn inside the shell's own `<main>`.
    (story, { parameters }) => ({
      components: { story: story() },
      template: parameters.page ? '<main class="px-4 py-6 sm:px-6 lg:px-8"><story /></main>' : '<story />',
    }),
  ],
  beforeEach({ parameters }) {
    localStorage.clear()
    sessionStorage.clear()
    resetSockets()
    Object.assign(config, { environment: SHELL.environment, store: SHELL.store, stream: true, mcp: null }, parameters.config)
    Object.assign(config.insights, { enabled: true, window: 60, min: 5, change: 50, forecast: 6 }, parameters.insights)
    useApi(parameters.api)
  },
  async afterEach(context) {
    await apiSettled()
    await checkStory(context, unhandledRequests())
  },
}
