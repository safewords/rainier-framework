// The story's router, for a play function to see where a click went.
export const current = { router: null, live: null }
export const where = () => current.router.currentRoute.value
