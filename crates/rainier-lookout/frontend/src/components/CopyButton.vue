<script setup>
// Copies a text, and says whether it did.
import { onBeforeUnmount, ref } from 'vue'

const props = defineProps({
  text: { type: String, required: true },
  // What is copied, for a screen reader: "the address".
  what: { type: String, required: true },
})

const said = ref('')
let timer = null
async function copy() {
  clearTimeout(timer)
  try {
    await navigator.clipboard.writeText(props.text)
    said.value = 'Copied'
  } catch {
    // No permission, or a page that is not https.
    said.value = 'Not copied. Select it instead.'
  }
  timer = setTimeout(() => (said.value = ''), 3000)
}
onBeforeUnmount(() => clearTimeout(timer))
</script>

<template>
  <span class="inline-flex items-center gap-2">
    <span class="text-xs text-zinc-500 dark:text-zinc-400" role="status">{{ said }}</span>
    <button type="button" class="lk-btn h-7 px-2 text-xs" @click="copy">Copy<span class="sr-only"> {{ what }}</span></button>
  </span>
</template>
