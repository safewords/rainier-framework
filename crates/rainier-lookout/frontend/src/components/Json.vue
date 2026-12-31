<script setup>
import { computed } from 'vue'

const props = defineProps({
  value: { type: [Object, Array, String, Number, Boolean], default: null },
  // What this is, for a screen reader: it scrolls, so the keyboard stops at it.
  label: { type: String, required: true },
})
const LIMIT = 64 * 1024
const text = computed(() => {
  const out = JSON.stringify(props.value, null, 2)
  return out.length > LIMIT ? `${out.slice(0, LIMIT)}\n… (cut short here; the API has the whole entry)` : out
})
</script>

<template>
  <pre
    tabindex="0"
    role="region"
    :aria-label="label"
    class="max-h-[28rem] overflow-auto rounded-lg bg-zinc-950 p-4 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-zinc-100 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-indigo-500 dark:bg-black/40"
  >{{ text }}</pre>
</template>
