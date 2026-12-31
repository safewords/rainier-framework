import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { storybookTest } from '@storybook/addon-vitest/vitest-plugin';
import { playwright } from '@vitest/browser-playwright';

/** The Chrome already installed. Elsewhere, name a channel in STORYBOOK_BROWSER. */
const CHROMES = ['/Applications/Google Chrome.app', '/opt/google/chrome/chrome'];
const chrome = process.env.STORYBOOK_BROWSER || (CHROMES.some((file) => existsSync(file)) ? 'chrome' : '');

// A busy machine is slow, and a commit is not refused for that. A test that
// hangs still fails.
const PATIENCE = { testTimeout: 60_000, hookTimeout: 60_000 };

/**
 * The `test` section of an app's Vitest config: the unit tests and every story,
 * as two projects of one run, so there is one coverage figure and it must be
 * 100 % for lines, branches, functions and statements.
 *
 * @param {object} options
 * @param {string} options.root      the app's directory
 * @param {string[]} options.unit    globs of the unit tests
 * @param {string} [options.environment] for the unit tests: 'node', or 'jsdom'/'happy-dom' where they mount components
 * @param {string[]} [options.setupFiles] for the unit tests
 * @param {string[]} [options.cover]    what must be covered (default: everything in src/)
 * @param {string[]} [options.uncovered] left out of it. Generated or vendored files only; say why beside each
 * @param {string[]} [options.prebundle] more packages for Vite to prepare up front
 */
export function testConfig({ root, unit, environment = 'node', setupFiles = [], cover = ['src/**/*.{js,ts,vue}'], uncovered = [], prebundle = [] }) {
  const { dependencies = {} } = JSON.parse(readFileSync(path.join(root, 'package.json'), 'utf8'));
  return {
    coverage: {
      // Instrumented before either project runs it, so the two agree on what a
      // branch is, and a file nothing loads counts at its full size.
      provider: 'istanbul',
      include: cover,
      exclude: ['**/*.stories.{js,ts}', '**/*.{test,spec}.*', '**/__tests__/**', 'src/test/**', '**/*.d.ts', ...uncovered],
      reporter: ['text-summary', 'html', 'json'],
      reportsDirectory: path.join(root, 'coverage'),
      thresholds: { 100: true },
    },
    projects: [
      { extends: true, test: { name: 'unit', include: unit, environment, setupFiles, ...PATIENCE } },
      {
        extends: true,
        plugins: [storybookTest({ configDir: path.join(root, '.storybook'), storybookScript: 'npm run storybook -- --no-open' })],
        // Vite prepares a dependency when it first meets it and reloads the
        // page, which mid-run is a story failing for no reason of its own.
        optimizeDeps: {
          include: ['@storybook/vue3-vite', '@storybook/addon-docs/blocks', '@storybook/addon-a11y/preview', 'axe-core', 'react', 'vue', ...Object.keys(dependencies).filter((name) => isScript(root, name)), ...prebundle],
        },
        test: {
          name: 'stories',
          ...PATIENCE,
          // Vitest stops when its usual port is taken, and other checkouts on
          // this machine run their tests too.
          api: { port: 24000 + (process.pid % 20000) },
          browser: {
            enabled: true,
            headless: true,
            screenshotFailures: false,
            provider: playwright(chrome ? { launchOptions: { channel: chrome } } : {}),
            instances: [{ browser: 'chromium' }],
            commands: { colorScheme: ({ page }, colorScheme) => page.emulateMedia({ colorScheme }) },
          },
        },
      },
    ],
  };
}

/** Fonts, icon kits and stylesheets are packages too, with nothing to prepare. */
function isScript(root, name) {
  try {
    const { main, module, exports } = JSON.parse(readFileSync(path.join(root, 'node_modules', name, 'package.json'), 'utf8'));
    return Boolean(main || module || (exports && (typeof exports === 'string' || exports['.']))) && !/^@fontsource|^@awesome\.me\//.test(name);
  } catch {
    return false;
  }
}
