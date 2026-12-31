<script setup>
// The one question asked before something that cannot be undone. A native
// `<dialog>`: the page behind it is inert, Escape cancels, and focus goes back
// to what opened it. Show it with `v-if`.
import { onBeforeUnmount, onMounted, ref, useId } from 'vue'

defineProps({
  // What will happen, as a question: "Delete everything Lookout has recorded?"
  title: { type: String, required: true },
  // What the button does, in its own words: "Delete everything", never "OK".
  action: { type: String, required: true },
  // The same while it is being done: "Deleting…".
  busyAction: { type: String, default: 'Working…' },
  busy: Boolean,
})
const emit = defineEmits(['confirm', 'cancel'])

const id = useId()
const dialog = ref(null)
onMounted(() => dialog.value.showModal())
onBeforeUnmount(() => dialog.value.close())
</script>

<template>
  <dialog
    ref="dialog"
    :aria-labelledby="`${id}-title`"
    :aria-describedby="`${id}-body`"
    class="m-auto w-[calc(100vw-2rem)] max-w-md rounded-xl border border-zinc-200 bg-white p-5 text-zinc-900 shadow-lg backdrop:bg-zinc-950/40 dark:border-zinc-700 dark:bg-zinc-900 dark:text-zinc-100"
    @close="emit('cancel')"
  >
    <h2 :id="`${id}-title`" class="text-base font-semibold">{{ title }}</h2>
    <div :id="`${id}-body`" class="mt-2 text-sm text-zinc-600 dark:text-zinc-300"><slot /></div>
    <div class="mt-5 flex flex-wrap justify-end gap-2">
      <button type="button" class="lk-btn" autofocus @click="emit('cancel')">Cancel</button>
      <button
        type="button"
        class="lk-btn border-rose-700 bg-rose-700 text-white hover:bg-rose-800 dark:border-rose-700 dark:bg-rose-700 dark:text-white dark:hover:bg-rose-800"
        :aria-disabled="busy"
        @click="busy || emit('confirm')"
      >{{ busy ? busyAction : action }}</button>
    </div>
  </dialog>
</template>
