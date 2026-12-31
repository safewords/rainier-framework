<script setup>
// Something failed: what, why, and a way to try again.
import { computed } from 'vue'

const props = defineProps({
  // An `ApiError`, or null for nothing to show.
  error: { type: Object, default: null },
  // What failed, in plain words: "Could not load the requests."
  what: { type: String, default: '' },
  // Tries it again. Leave it out only where the page has its own way.
  retry: { type: Function, default: null },
})
const messages = computed(() => {
  const errors = props.error && props.error.errors
  if (!errors || typeof errors !== 'object') return []
  return Object.values(errors).flat().map(String)
})
</script>

<template>
  <div
    v-if="error"
    role="alert"
    class="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-lg border border-rose-200 bg-rose-50 px-4 py-3 text-sm text-rose-800 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300"
  >
    <div class="min-w-0 flex-1">
      <p class="font-semibold">{{ what || error.message }}</p>
      <p v-if="what" class="mt-0.5">{{ error.message }}</p>
      <ul v-if="messages.length" class="mt-1 list-disc pl-5">
        <li v-for="(message, i) in messages" :key="i">{{ message }}</li>
      </ul>
    </div>
    <button v-if="retry" type="button" class="lk-btn" @click="retry()">Try again</button>
  </div>
</template>
