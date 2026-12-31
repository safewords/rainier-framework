import { defineConfig, mergeConfig } from 'vitest/config'

import { testConfig } from './.storybook/kit/vitest.js'
import site from './vite.config.js'

// Apart from vite.config.js, so building the dashboard needs none of this.
export default defineConfig(
  mergeConfig(site, {
    test: testConfig({
      root: import.meta.dirname,
      unit: ['src/**/*.test.js', 'scripts/**/*.test.js'],
      environment: 'jsdom',
      // The build's two entry points: `main.js` mounts the app on the server's
      // page, `replay-recorder.js` puts rrweb's recorder on `window`.
      uncovered: ['src/main.js', 'src/replay-recorder.js'],
    }),
  }),
)
