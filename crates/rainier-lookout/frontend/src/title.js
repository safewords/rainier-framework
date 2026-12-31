import { watchEffect } from 'vue'

/** `POST /orders 500 · Requests · Lookout`: the item, its section, then the app. */
export const titled = (...parts) => [...parts.filter(Boolean), 'Lookout'].join(' · ')

/**
 * Name the browser's tab after what a page has loaded. `parts` answers an
 * array, or null while there is nothing to name yet, which leaves the route's
 * own title.
 */
export function usePageTitle(parts) {
  watchEffect(() => {
    const found = parts()
    if (found) document.title = titled(...found)
  })
}
