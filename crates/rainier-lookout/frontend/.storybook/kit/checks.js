import axe from 'axe-core';

/**
 * What every story is held to in the tests, beyond not throwing. It fails for:
 *
 *  - a Vue warning that means the component is used or built wrong
 *  - a request nothing in `parameters.api` answers
 *  - a picture that does not load, or anything fetched from another host
 *  - text without enough contrast in the dark theme (the a11y addon has
 *    checked the light one)
 *  - a page that scrolls sideways at 320 px (WCAG 1.4.10, Reflow)
 *
 * In Storybook itself these are printed and the story stays on screen.
 * `parameters.allow` is a list of patterns for what a story breaks on purpose;
 * say why beside it.
 */

/**
 * `parameters.a11y` for every story: a finding fails it. WCAG 2.2 AA, which axe
 * leaves out unless asked (24 px targets), and axe's best practices.
 */
export const ACCESSIBILITY = {
  test: 'error',
  options: { runOnly: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa', 'best-practice'] },
};

const MISUSE = [
  /Failed to resolve (component|directive)/,
  /Missing required prop/,
  /Invalid prop/,
  /was accessed during render but is not defined/,
  /Extraneous non-(props|emits)/,
  /Unhandled error during execution/,
  /injection .* not found/,
  /Runtime directive used on component with non-element root node/,
];

const inTests = () => Boolean(globalThis.__vitest_browser__);
let warnings = [];

export function watchForProblems(app) {
  warnings = [];
  app.config.warnHandler = (message, _instance, trace) => {
    console.warn(`[Vue warn]: ${message}${trace}`);
    if (MISUSE.some((pattern) => pattern.test(message))) warnings.push(message);
  };
}

/** Something this app counts as a problem, such as an icon that does not exist. */
export const problem = (message) => warnings.push(message);

/**
 * @param context what Storybook gives `afterEach`
 * @param {string[]} unhandled requests nothing answered
 * @param {{ setDark?: (dark: boolean) => void }} [theme] only for an app whose
 *   theme is a class or attribute. Without it, the browser's colour scheme is
 *   switched, which is what `prefers-color-scheme` follows.
 */
export async function checkStory({ canvasElement, parameters }, unhandled, theme = {}) {
  const problems = [
    ...warnings,
    ...unhandled.map((request) => `Nothing mocks ${request}: add it to parameters.api`),
    ...(await brokenImages(canvasElement)).map((src) => `A picture did not load: ${src}`),
    ...foreignRequests().map((url) => `Loaded from another host: ${url}`),
    ...(inTests() ? [...(await darkContrast(theme)), ...(await sidewaysScroll())] : []),
  ].filter((found) => !(parameters.allow ?? []).some((pattern) => pattern.test(found)));

  if (!problems.length) return;
  const report = `This story does not render as the site should:\n${[...new Set(problems)].map((found) => `  - ${found}`).join('\n')}`;
  if (inTests()) throw new Error(report);
  console.error(`[storybook] ${report}`);
}

const settle = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));

async function darkContrast({ setDark }) {
  const { commands } = await import('vitest/browser');
  const still = document.createElement('style');
  still.textContent = '*,*::before,*::after{transition:none!important;animation:none!important}';
  document.head.append(still);
  const turn = async (dark) => {
    if (setDark) setDark(dark);
    else await commands.colorScheme(dark ? 'dark' : 'light');
    await settle();
  };
  try {
    await turn(true);
    const { violations } = await axe.run(document.body, { runOnly: ['color-contrast'], resultTypes: ['violations'] });
    return violations.flatMap(({ nodes }) => nodes.map(({ target, any }) => `Dark theme, not enough contrast at ${target.join(' ')}: ${any[0]?.message ?? ''}`));
  } finally {
    await turn(false);
    still.remove();
  }
}

async function sidewaysScroll() {
  const { page } = await import('vitest/browser');
  const before = [window.innerWidth, window.innerHeight];
  await page.viewport(320, 800);
  await settle();
  const wide = document.documentElement.scrollWidth - document.documentElement.clientWidth;
  let widest = null;
  if (wide > 1) {
    const over = [...document.body.querySelectorAll('*')].filter((el) => el.getBoundingClientRect().right > 321);
    widest = over.sort((a, b) => b.getBoundingClientRect().right - a.getBoundingClientRect().right)[0];
  }
  await page.viewport(...before);
  await settle();
  return wide > 1 ? [`Scrolls sideways by ${wide}px at 320px wide${widest ? `, because of <${widest.tagName.toLowerCase()} class="${widest.getAttribute('class') ?? ''}">` : ''}`] : [];
}

async function brokenImages(root) {
  const images = [...root.querySelectorAll('img')].filter((img) => img.currentSrc || img.getAttribute('src'));
  const broken = await Promise.all(
    images.map(async (img) => {
      // A lazy picture below the fold never starts, and is not broken.
      if (!img.complete && img.loading === 'lazy') return false;
      const late = new Promise((resolve) => setTimeout(resolve, 3000));
      if (!img.complete) await Promise.race([late, new Promise((resolve) => ['load', 'error'].forEach((type) => img.addEventListener(type, resolve, { once: true })))]);
      // Taken off the page because it failed: nobody sees it.
      return img.isConnected && !(img.complete && img.naturalWidth > 0);
    }),
  );
  return images.filter((_, i) => broken[i]).map((img) => img.currentSrc || img.src);
}

function foreignRequests() {
  const urls = performance.getEntriesByType('resource').map((entry) => entry.name);
  performance.clearResourceTimings();
  return urls.filter((name) => /^https?:/.test(name) && new URL(name).hostname !== window.location.hostname);
}
