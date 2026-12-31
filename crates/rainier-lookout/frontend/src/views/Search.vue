<script setup>
import { computed, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import BatchList from '../components/BatchList.vue'
import DataTable from '../components/DataTable.vue'
import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Pill from '../components/Pill.vue'
import SeverityPill from '../components/SeverityPill.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { count, familyKey, issueRoute, plural, SEVERITIES, time, TYPES } from '../format.js'
import { useLoad } from '../load.js'

const ENTRY_TYPES = ['exception', 'query', 'job', 'http_client']

const route = useRoute()
const router = useRouter()
const q = computed(() => String(route.query.q ?? '').trim())
const text = ref(q.value)

function submit() {
  const value = text.value.trim()
  router.replace({ query: value ? { q: value } : {} })
}

// Each list on its own, so one that fails leaves the others standing.
const LISTS = {
  cases: (query) => api.cases({ ...query, limit: 20 }),
  ...Object.fromEntries(ENTRY_TYPES.map((type) => [type, (query) => api.entries(type, { ...query, limit: 20 })])),
  batches: (query) => api.batches({ ...query, limit: 50 }),
}
const found = ref({})
const failures = ref({})
const { loading, load } = useLoad()
const rowsOf = (name) => found.value[name] ?? []
const tally = (name) => (loading.value || failures.value[name] ? '' : rowsOf(name).length)

async function search() {
  text.value = q.value
  found.value = {}
  failures.value = {}
  loading.value = true
  if (!q.value) return
  await load(
    () => Promise.allSettled(Object.values(LISTS).map((ask) => ask({ q: q.value }))),
    (answers) => {
      Object.keys(LISTS).forEach((name, i) => {
        if (answers[i].status === 'fulfilled') found.value[name] = answers[i].value.data
        else failures.value[name] = answers[i].reason
      })
    },
  )
}
watch(q, search, { immediate: true })

const total = computed(() => Object.values(found.value).reduce((n, rows) => n + rows.length, 0))
const summary = computed(() => {
  if (loading.value) return `Searching for “${q.value}”…`
  const failed = Object.keys(failures.value).length
  return `${plural(total.value, 'result')} for “${q.value}”.${failed ? ` ${plural(failed, 'list')} could not be searched.` : ''}`
})

const LABEL = { exception: 'Message', query: 'SQL', job: 'Job', http_client: 'Request' }
const entryColumns = (type) => [
  { key: 'summary', label: LABEL[type], sortable: true, value: (e) => e.summary, text: (e) => e.summary, class: 'font-mono text-[12.5px]' },
  ...(type === 'exception'
    ? []
    : [{ key: 'duration', label: 'Duration', title: 'How long this one took', align: 'right', sortable: true, value: (e) => e.duration_us, text: (e) => time(e.duration_us) }]),
  { key: 'batch', label: 'Happened in', title: 'The request, job or command it happened in', text: (e) => e.batch_id },
  { key: 'when', label: 'When', title: 'When it was recorded', align: 'right', sortable: true, value: (e) => e.occurred_at, text: (e) => e.occurred_at },
]

const STATUS_TONE = { open: 'bad', resolved: 'ok', ignored: 'neutral' }
const caseColumns = [
  { key: 'title', label: 'Case', sortable: true, value: (c) => c.title, text: (c) => c.title, class: 'font-mono text-[12.5px]' },
  { key: 'severity', label: 'Severity', sortable: true, value: (c) => SEVERITIES.indexOf(c.severity), text: (c) => c.severity },
  { key: 'status', label: 'Status', sortable: true, value: (c) => c.status, text: (c) => c.status },
  { key: 'occurrences', label: 'Count', title: 'How many times it happened', align: 'right', sortable: true, value: (c) => c.occurrences, text: (c) => count(c.occurrences) },
  { key: 'last', label: 'Last occurrence', title: 'When it last happened', align: 'right', sortable: true, value: (c) => c.last_seen, text: (c) => c.last_seen },
]
</script>

<template>
  <div class="space-y-6">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Search</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">Requests, jobs, page views, entries and cases whose summary or fingerprint contains the text.</p>
    </div>

    <form class="flex gap-2" role="search" aria-label="Search page" @submit.prevent="submit">
      <input v-model="text" type="search" class="lk-input min-w-0 flex-1 sm:max-w-md" placeholder="Search Lookout…" aria-label="Search Lookout" />
      <button type="submit" class="lk-btn">Search</button>
    </form>

    <p class="text-sm text-zinc-500 empty:sr-only dark:text-zinc-400" role="status">{{ q ? summary : '' }}</p>
    <div v-if="!q" class="lk-card"><Empty>Type something to search for.</Empty></div>

    <template v-else>
      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Cases</h2>
          <span class="text-xs text-zinc-500 dark:text-zinc-400">{{ tally('cases') }}</span>
          <RouterLink :to="{ name: 'cases' }" class="ml-auto text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400">All cases →</RouterLink>
        </header>
        <div v-if="failures.cases" class="p-4"><ErrorBox :error="failures.cases" what="Could not search the cases." :retry="search" /></div>
        <DataTable
          v-else
          :columns="caseColumns"
          :rows="rowsOf('cases')"
          :row-key="(c) => c.id"
          :to="(c) => ({ name: 'case', params: { id: c.id } })"
          :loading="loading"
          empty="No cases match."
          label="Matching cases"
        >
          <template #cell-severity="{ row }"><SeverityPill :severity="row.severity" /></template>
          <template #cell-status="{ row }"><Pill :tone="STATUS_TONE[row.status]">{{ row.status }}</Pill></template>
          <template #cell-last="{ row }"><span class="text-zinc-500 dark:text-zinc-400"><TimeAgo :at="row.last_seen" /></span></template>
        </DataTable>
      </section>

      <section v-for="type in ENTRY_TYPES" :key="type" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">{{ TYPES[type] }}</h2>
          <span class="text-xs text-zinc-500 dark:text-zinc-400">{{ tally(type) }}</span>
          <RouterLink :to="{ name: 'entries', params: { type } }" class="ml-auto text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400">All {{ TYPES[type].toLowerCase() }} →</RouterLink>
        </header>
        <div v-if="failures[type]" class="p-4"><ErrorBox :error="failures[type]" :what="`Could not search the ${TYPES[type].toLowerCase()}.`" :retry="search" /></div>
        <DataTable
          v-else
          :columns="entryColumns(type)"
          :rows="rowsOf(type)"
          :row-key="(e) => `${e.batch_id}/${e.id}`"
          :to="(e) => issueRoute(type, familyKey(e))"
          :loading="loading"
          :empty="`No ${TYPES[type].toLowerCase()} match.`"
          :label="`Matching ${TYPES[type].toLowerCase()}`"
        >
          <template #cell-batch="{ row }">
            <RouterLink
              :to="{ name: 'batch', params: { id: row.batch_id } }"
              class="font-mono text-xs text-indigo-600 hover:underline dark:text-indigo-400"
            >{{ row.batch_id.slice(0, 8) }}</RouterLink>
          </template>
          <template #cell-when="{ row }"><span class="text-zinc-500 dark:text-zinc-400"><TimeAgo :at="row.occurred_at" /></span></template>
        </DataTable>
      </section>

      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Requests, jobs and page views</h2>
          <span class="text-xs text-zinc-500 dark:text-zinc-400">{{ tally('batches') }}</span>
          <RouterLink :to="{ name: 'batches', query: { kind: 'request', q } }" class="ml-auto text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400">Search every request →</RouterLink>
        </header>
        <div v-if="failures.batches" class="p-4"><ErrorBox :error="failures.batches" what="Could not search the requests, jobs and page views." :retry="search" /></div>
        <BatchList v-else :batches="rowsOf('batches')" :loading="loading" empty="No requests, jobs or page views match." label="Matching requests, jobs and page views" />
      </section>
    </template>
  </div>
</template>
