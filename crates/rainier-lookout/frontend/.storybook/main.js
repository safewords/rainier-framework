/** @type { import('@storybook/vue3-vite').StorybookConfig } */
export default {
  framework: '@storybook/vue3-vite',
  stories: ['../src/**/*.mdx', '../src/**/*.stories.js'],
  addons: ['@storybook/addon-docs', '@storybook/addon-a11y', '@storybook/addon-vitest'],
  storySorts: [{ order: ['Guide', 'App', 'Pages', 'Charts', 'Tables', 'Work', 'Parts'], method: 'alphabetical' }],
  core: { disableTelemetry: true, disableWhatsNewNotifications: true },
}
