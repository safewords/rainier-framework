/** The moment `seconds` ago, as the API writes it. */
export const before = (seconds) => new Date(Date.now() - seconds * 1000).toISOString()

/** `iso`, `ms` later. */
export const later = (iso, ms) => new Date(Date.parse(iso) + ms).toISOString()
