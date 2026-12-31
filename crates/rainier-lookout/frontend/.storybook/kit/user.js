import { userEvent as simulated } from 'storybook/test';

/**
 * Real keys and clicks, for a play function about a native `<dialog>`, a
 * `popover` or `inert`: the simulated ones do not close, dismiss or skip them.
 *
 *     const user = await realUser();
 *     await user.keyboard('{Escape}');
 *
 * They exist only in the tests; in Storybook itself this is the simulated one.
 */
export async function realUser() {
  return globalThis.__vitest_browser__ ? (await import('vitest/browser')).userEvent : simulated;
}
