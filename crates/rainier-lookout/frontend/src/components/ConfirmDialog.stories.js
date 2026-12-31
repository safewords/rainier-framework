import { ref } from 'vue'
import { expect, fn, screen, waitFor } from 'storybook/test'
import { realUser } from '../../.storybook/kit/user.js'
import ConfirmDialog from './ConfirmDialog.vue'

/** The question before something that cannot be undone. Cancel has the focus, Escape cancels. */
export default {
  title: 'Parts/Confirm',
  component: ConfirmDialog,
  args: { title: 'Delete everything Lookout has recorded?', action: 'Delete everything', onConfirm: fn(), onCancel: fn() },
  parameters: { docs: { story: { inline: false, height: '20rem' } } },
  render: (args) => ({
    components: { ConfirmDialog },
    setup() {
      const open = ref(false)
      return { args, open, cancel: () => { open.value = false; args.onCancel() } }
    },
    template: '<button class="lk-btn" @click="open = true">Clear</button><ConfirmDialog v-if="open" v-bind="args" @cancel="cancel">This cannot be undone.</ConfirmDialog>',
  }),
}

export const Default = {
  async play({ canvas, args }) {
    const user = await realUser()
    const opener = canvas.getByRole('button', { name: 'Clear' })
    await user.click(opener)
    await expect(screen.getByRole('dialog', { name: args.title })).toHaveAccessibleDescription('This cannot be undone.')
    await expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus()
    await user.keyboard('{Escape}')
    await waitFor(() => expect(opener).toHaveFocus())
    await expect(args.onCancel).toHaveBeenCalled()
    await expect(args.onConfirm).not.toHaveBeenCalled()

    await user.click(opener)
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())

    await user.click(opener)
    await user.click(screen.getByRole('button', { name: args.action }))
    await expect(args.onConfirm).toHaveBeenCalledOnce()
  },
}
/** Pressed twice, it still happens once. */
export const Busy = {
  args: { busy: true, busyAction: 'Deleting…' },
  async play({ canvas, args }) {
    const user = await realUser()
    await user.click(canvas.getByRole('button', { name: 'Clear' }))
    screen.getByRole('button', { name: 'Deleting…' }).focus()
    await user.keyboard('{Enter}')
    await expect(args.onConfirm).not.toHaveBeenCalled()
  },
}
