// What this browser remembers for the viewer. A private window can refuse
// storage: then nothing is remembered, and everything still works.

export function recall(key) {
  try {
    return JSON.parse(window.localStorage.getItem(key))
  } catch {
    return null
  }
}

/** `null` forgets it. */
export function remember(key, value) {
  try {
    if (value === null) window.localStorage.removeItem(key)
    else window.localStorage.setItem(key, JSON.stringify(value))
  } catch {
    // Refused.
  }
}
