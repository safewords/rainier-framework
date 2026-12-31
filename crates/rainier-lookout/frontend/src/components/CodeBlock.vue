<script setup>
// A command or a file to copy. It scrolls sideways in its own box.
defineProps({ code: { type: String, required: true }, label: { type: String, required: true } })
</script>

<template>
  <pre
    tabindex="0"
    role="region"
    :aria-label="label"
    class="overflow-x-auto rounded-md bg-zinc-100 p-3 font-mono text-xs focus-visible:outline-2 focus-visible:outline-indigo-500 dark:bg-zinc-950"
  >{{ code }}</pre>
</template>
