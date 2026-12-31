import { expect } from 'storybook/test'
import CodeBlock from './CodeBlock.vue'

/** A command or a small file, as it should be pasted. */
export default { title: 'Parts/Code block', component: CodeBlock, args: { label: 'The command', code: 'MCP_ENABLED=true\nMCP_TOKENS=…' } }

export const Default = {}
/** Long lines scroll in the box, which the keyboard reaches; the page stays where it is. */
export const LongLine = {
  args: { code: `curl -sS -X POST https://app.example.com/mcp ${"-H 'Content-Type: application/json' ".repeat(6)}` },
  async play({ canvas, userEvent }) {
    await userEvent.tab()
    await expect(canvas.getByRole('region', { name: 'The command' })).toHaveFocus()
  },
}
