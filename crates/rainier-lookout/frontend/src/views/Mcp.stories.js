import { expect } from 'storybook/test'
import Mcp from './Mcp.vue'
import { MCP } from '../test/fixtures/status.js'

/** How to connect an AI client to the application's own MCP server. It never shows a token. */
export default { title: 'Pages/MCP', component: Mcp, parameters: { page: true, config: { mcp: MCP } } }

const code = (canvas, name) => canvas.getByRole('region', { name }).textContent

export const Default = {
  async play({ canvas }) {
    const address = `${window.location.origin}/mcp`
    await expect(code(canvas, 'The command')).toBe(`claude mcp add --transport http example-shop ${address} \\\n  --header "Authorization: Bearer $MCP_TOKEN"`)
    await expect(JSON.parse(code(canvas, '.mcp.json'))).toEqual({
      mcpServers: { 'example-shop': { type: 'http', url: address, headers: { Authorization: 'Bearer ${MCP_TOKEN}' } } },
    })
    await expect(code(canvas, 'The curl command')).toContain('-H "Authorization: Bearer $MCP_TOKEN" \\\n')
    await expect(canvas.getByText('orders_find')).toBeVisible()
    await expect(canvas.getByRole('button', { name: 'Copy the address' })).toBeVisible()
  },
}
/** On a developer's own machine no token is asked for, so none is mentioned. */
export const OpenLocally = {
  parameters: { config: { mcp: { ...MCP, open: true, tokens: false } } },
  async play({ canvas }) {
    await expect(canvas.getByText('open: local environment')).toBeVisible()
    await expect(code(canvas, 'The command')).not.toContain('Authorization')
    await expect(code(canvas, 'The curl command')).not.toContain('Authorization')
    await expect(JSON.parse(code(canvas, '.mcp.json')).mcpServers['example-shop']).not.toHaveProperty('headers')
  },
}
/** Nobody can connect with a token until one is set. */
export const NoToken = {
  parameters: { config: { mcp: { ...MCP, tokens: false } } },
  async play({ canvas }) {
    await expect(canvas.getByText('no token configured')).toBeVisible()
  },
}
/** Lookout's tools are off, the application has none of its own, and its name has no letter a client accepts. */
export const NothingOffered = {
  parameters: { config: { mcp: { ...MCP, name: '店', tools: [], prompts: [] } } },
  async play({ canvas }) {
    await expect(code(canvas, 'The command')).toContain('--transport http app ')
  },
}
export const Off = {
  parameters: { config: { mcp: null } },
  async play({ canvas }) {
    await expect(canvas.getByRole('heading', { name: 'No MCP server here' })).toBeVisible()
    await expect(code(canvas, 'Settings')).toContain('MCP_ENABLED=true')
  },
}
export const Phone = { globals: { viewport: { value: 'mobile1' } } }
