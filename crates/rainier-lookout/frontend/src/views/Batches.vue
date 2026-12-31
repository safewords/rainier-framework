<script setup>
import { computed, reactive, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import BatchList from '../components/BatchList.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LoadMore from '../components/LoadMore.vue'
import { api } from '../api.js'
import { KINDS, TYPES } from '../format.js'
import { usePolling } from '../live.js'
import { usePages } from '../load.js'

const PAGE = 50
const TEXT = ['q', 'route', 'user', 'tag', 'type']
const route = useRoute()
const router = useRouter()

// The address says what is listed. The form is a draft of it, which Apply
// turns into the next address.
const text = (key) => String(route.query[key] ?? '')
const filters = computed(() => ({
  kind: text('kind') || 'request',
  ...Object.fromEntries(TEXT.map((key) => [key, text(key)])),
  exception: text('exception') === '1',
  slow: text('slow') === '1',
  trace: text('trace'),
}))
const label = computed(() => (KINDS.find((k) => k.key === filters.value.kind) || { label: 'Recorded work' }).label)
const filtered = computed(() => Object.entries(filters.value).some(([key, value]) => key !== 'kind' && value))
const form = reactive({ ...filters.value })

function apply() {
  const query = { kind: filters.value.kind }
  for (const key of TEXT) if (form[key].trim()) query[key] = form[key].trim()
  for (const key of ['exception', 'slow']) if (form[key]) query[key] = '1'
  if (filters.value.trace) query.trace = filters.value.trace
  router.replace({ query })
}
const reset = () => router.replace({ query: { kind: filters.value.kind } })
function anyTrace() {
  const { trace: _trace, ...query } = route.query
  router.replace({ query })
}

const { rows, next, more, loading, error, start, refresh, loadMore, retry } = usePages(
  (before) => api.batches({ ...filters.value, limit: PAGE, before }),
  (batch) => batch.id,
)
watch(
  () => JSON.stringify(filters.value),
  () => {
    Object.assign(form, filters.value)
    start()
  },
  { immediate: true },
)
usePolling(refresh)
</script>

<template>
  <div class="space-y-4">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">{{ label }}</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">Newest first. Open one to see everything it did.</p>
    </div>

    <nav class="-mx-4 flex gap-1 overflow-x-auto border-b border-zinc-200 px-4 sm:mx-0 sm:px-0 dark:border-zinc-800" aria-label="Kind">
      <RouterLink
        v-for="k in KINDS"
        :key="k.key"
        :to="{ name: 'batches', query: { kind: k.key } }"
        class="-mb-px border-b-2 px-3 py-2 text-sm whitespace-nowrap transition"
        :class="k.key === filters.kind
          ? 'border-indigo-600 font-semibold text-indigo-700 dark:border-indigo-400 dark:text-indigo-300'
          : 'border-transparent text-zinc-500 hover:text-zinc-800 dark:text-zinc-400 dark:hover:text-zinc-200'"
        :aria-current="k.key === filters.kind ? 'page' : undefined"
      >{{ k.label }}</RouterLink>
    </nav>

    <form class="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:flex lg:flex-wrap lg:items-center" @submit.prevent="apply">
      <input
        v-model="form.q"
        class="lk-input col-span-2 sm:col-span-3 lg:w-64"
        type="search"
        placeholder="Search summaries…"
        aria-label="Search"
      />
      <input v-model="form.route" class="lk-input lg:w-44" type="search" placeholder="Route name" aria-label="Route name" />
      <input v-model="form.user" class="lk-input lg:w-32" type="search" placeholder="User id" aria-label="User id" />
      <input v-model="form.tag" class="lk-input lg:w-32" type="search" placeholder="Tag" aria-label="Tag" />
      <select v-model="form.type" class="lk-input lg:w-44" aria-label="Has an entry of type" @change="apply">
        <option value="">Any entries</option>
        <option v-for="(name, key) in TYPES" :key="key" :value="key">Has {{ name.toLowerCase() }}</option>
      </select>
      <label class="flex items-center gap-2 text-sm text-zinc-600 dark:text-zinc-300">
        <input v-model="form.exception" type="checkbox" class="size-4 accent-indigo-600" @change="apply" /> Exceptions
      </label>
      <label class="flex items-center gap-2 text-sm text-zinc-600 dark:text-zinc-300">
        <input v-model="form.slow" type="checkbox" class="size-4 accent-indigo-600" @change="apply" /> Slow
      </label>
      <div class="col-span-2 flex gap-2 sm:col-span-3 lg:col-span-1">
        <button type="submit" class="lk-btn">Apply</button>
        <button v-if="filtered" type="button" class="lk-btn" @click="reset">Reset</button>
      </div>
    </form>

    <p v-if="filters.trace" class="flex flex-wrap items-center gap-2 text-sm text-zinc-600 dark:text-zinc-300">
      <span class="min-w-0">Only those in trace <span class="font-mono text-xs break-all">{{ filters.trace }}</span></span>
      <button type="button" class="lk-btn" @click="anyTrace">Any trace</button>
    </p>

    <ErrorBox :error="error" :what="`Could not load the ${label.toLowerCase()}.`" :retry="retry" />

    <section v-if="!error || rows.length" class="lk-card">
      <BatchList
        :batches="rows"
        :loading="loading"
        :label="label"
        :empty="filtered ? 'Nothing matches those filters.' : 'Nothing recorded yet.'"
      />
      <LoadMore v-if="next" :loading="more" @more="loadMore" />
    </section>
  </div>
</template>
