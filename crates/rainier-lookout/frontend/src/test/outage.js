import { raw } from '../../.storybook/kit/mockApi.js'
import { handlers } from './fixtures/api.js'

let down = false

/**
 * The parts of a story in which these requests fail until `mend()`:
 * `export const Failed = { ...outage('GET /_lookout/api/cases'), play }`.
 */
export const outage = (...keys) => ({
  beforeEach() {
    down = true
  },
  parameters: { api: Object.fromEntries(keys.map((key) => [key, (request) => (down ? raw(500, '') : handlers[key](request))])) },
})
export const breakIt = () => (down = true)
export const mend = () => (down = false)
