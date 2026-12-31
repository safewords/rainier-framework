<script setup>
import { computed, ref } from 'vue'

import DataTable from '../components/DataTable.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Flags from '../components/Flags.vue'
import LoadMore from '../components/LoadMore.vue'
import Pill from '../components/Pill.vue'
import StatTile from '../components/StatTile.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { exceptionOf, outcome, repeatsOf, slowOf } from '../entries.js'
import { familyKey, isNPlusOne, issueRoute, percent, time, TYPES } from '../format.js'
import { usePolling } from '../live.js'
import { usePages } from '../load.js'

const props = defineProps({ type: { type: String, required: true } })
const PAGE = 100

const {
  rows: entries,
  next,
  more,
  loading,
  error,
  start,
  refresh,
  loadMore,
  retry,
} = usePages((before) => api.entries(props.type, { limit: PAGE, before }))
start()
usePolling(refresh)

const title = computed(() => TYPES[props.type] || props.type)
const typeName = (type) => TYPES[type] || type

// Slow entries are one list of several kinds of work. This narrows it to the
// one kind that was slow, and nothing else.
const slowType = ref('')
const slowTypes = computed(() => (props.type === 'slow' ? [...new Set(entries.value.map((e) => slowOf(e).type))].sort((a, b) => typeName(a).localeCompare(typeName(b))) : []))
const visible = computed(() => (slowType.value ? entries.value.filter((e) => slowOf(e).type === slowType.value) : entries.value))
const emptyText = computed(() =>
  slowType.value ? `No slow ${typeName(slowType.value).toLowerCase()} in the entries loaded.` : `No ${title.value.toLowerCase()} recorded.`,
)

const howMany = (test) => entries.value.filter(test).length
const tagged = (tag) => howMany((e) => e.tags.includes(tag))
const STATS = {
  query: () => [
    ['Shown', entries.value.length],
    ['Slow', tagged('slow')],
    ['In an N+1', howMany((e) => isNPlusOne(e.tags))],
  ],
  cache() {
    const hits = tagged('hit')
    const misses = tagged('miss')
    return [
      ['Hits', hits],
      ['Misses', misses],
      ['Hit rate', hits + misses ? percent((hits * 100) / (hits + misses)) : '—'],
    ]
  },
  job: () => [
    ['Shown', entries.value.length],
    ['Failed', tagged('failed')],
  ],
}
const stats = computed(() => (entries.value.length && STATS[props.type]?.()) || [])

/** Exceptions by fingerprint, most frequent first. The list is newest first, so the first of each is its latest. */
const groups = computed(() => {
  if (props.type !== 'exception') return []
  return [...Map.groupBy(entries.value, familyKey)].map(([key, [latest, ...rest]]) => ({ key, latest, count: rest.length + 1 }))
})
const topGroup = computed(() => Math.max(...groups.value.map((g) => g.count)))

// --- Columns, chosen per type so every value sits under a heading that says
// what it is.

const rowKey = (e) => `${e.batch_id}/${e.id}`
const toBatch = (e) => ({ name: 'batch', params: { id: e.batch_id } })

const MONO = { class: 'font-mono text-[12.5px]' }
const NUMBER = { align: 'right' }
const column = (key, label, read, more) => ({ key, label, sortable: true, value: read, text: read, ...more })
const timed = (key, label, read, title) => column(key, label, read, { title, ...NUMBER, text: (e) => time(read(e)) })
const took = (title = 'How long this one took') => timed('duration', 'Duration', (e) => e.duration_us, title)
const how = (label, title) => column('outcome', label, (e) => outcome(e)?.text, { title })
const WHEN = column('when', 'When', (e) => e.occurred_at, { title: 'When it was recorded', ...NUMBER })

const COLUMNS = {
  query: [
    column('summary', 'SQL', (e) => e.summary, MONO),
    { key: 'flags', label: 'Flags', title: 'Over the slow threshold, or part of an N+1 run', text: (e) => e.tags.join(' ') },
    took(),
    { key: 'batch', label: 'Ran in', title: 'The request, job or command that ran it', text: (e) => e.batch_id },
    WHEN,
  ],
  n_plus_one: [
    column('summary', 'Query', (e) => repeatsOf(e).sql, MONO),
    column('count', 'Count', (e) => repeatsOf(e).count, { title: 'How many times this query repeated in one request or job', ...NUMBER }),
    took('Total time spent in all the repeats of this query'),
    timed('average', 'Avg per query', (e) => repeatsOf(e).average_us, 'Total time divided by the number of repeats'),
    WHEN,
  ],
  cache: [
    column('summary', 'Operation', (e) => e.family_hash),
    column('key', 'Key', (e) => e.content?.['cache.key'], { title: 'The cache key (only when key capture is on)', ...MONO }),
    how('Hit / miss'),
    took(),
    WHEN,
  ],
  http_client: [column('summary', 'Request', (e) => [e.content?.['http.request.method'], e.content?.['url.full']].filter(Boolean).join(' ') || e.summary, { title: 'Method and URL', ...MONO }), how('Status', 'The response status'), took(), WHEN],
  log: [column('summary', 'Message', (e) => e.content?.message || e.summary), how('Level'), WHEN],
  job: [column('summary', 'Job', (e) => e.content?.['rainier.job.name'] || e.summary, MONO), how('Outcome'), took('How long this run of the job took'), WHEN],
  exception: [column('summary', 'Message', (e) => exceptionOf(e).message, MONO), column('kind', 'Kind', (e) => exceptionOf(e).kind), WHEN],
  slow: [
    column('summary', 'What', (e) => slowOf(e).what, MONO),
    column('of', 'Type', (e) => typeName(slowOf(e).type), { title: 'What kind of work was slow' }),
    took(),
    timed('threshold', 'Threshold', (e) => slowOf(e).threshold_us, 'The slow threshold it went over'),
    WHEN,
  ],
}
const OTHER = [column('summary', 'Summary', (e) => e.summary, MONO), how('Detail'), took(), WHEN]
const columns = computed(() => COLUMNS[props.type] || OTHER)

const groupColumns = [
  column('message', 'Message', (g) => exceptionOf(g.latest).message, { text: (g) => `${exceptionOf(g.latest).message} ${g.key}`, ...MONO }),
  column('kind', 'Kind', (g) => exceptionOf(g.latest).kind),
  column('count', 'Count', (g) => g.count, { title: 'How many of the entries shown share this fingerprint', ...NUMBER }),
  column('last', 'Last occurrence', (g) => g.latest.occurred_at, { title: 'When the latest of them happened', ...NUMBER }),
]
</script>

<template>
  <div class="space-y-5">
    <div class="flex flex-wrap items-end justify-between gap-3">
      <div>
        <h1 class="text-xl font-semibold tracking-tight">{{ title }}</h1>
        <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">Newest first, across every request and job kept.</p>
      </div>
      <label v-if="type === 'slow'" class="block text-sm">
        <span class="lk-th">Type</span>
        <select v-model="slowType" class="lk-input mt-1 w-48" aria-label="Filter by type">
          <option value="">All types</option>
          <option v-for="kind in slowTypes" :key="kind" :value="kind">{{ typeName(kind) }}</option>
        </select>
      </label>
    </div>

    <ErrorBox :error="error" :what="`Could not load the ${title.toLowerCase()}.`" :retry="retry" />

    <div v-if="stats.length" class="grid grid-cols-2 gap-3 sm:flex sm:flex-wrap">
      <StatTile v-for="[name, value] in stats" :key="name" :label="name" :value="value" class="sm:min-w-32" />
    </div>

    <section v-if="groups.length" class="lk-card">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">Grouped</h2>
        <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">by fingerprint, across the {{ entries.length }} shown · opens every one like it</span>
      </header>
      <DataTable
        :columns="groupColumns"
        :rows="groups"
        :row-key="(g) => g.key"
        :to="(g) => issueRoute(type, g.key)"
        :initial-sort="{ key: 'count', dir: 'desc' }"
        filterable
        filter-placeholder="Filter exceptions…"
        label="Grouped exceptions"
      >
        <template #cell-message="{ row }">
          <span class="block truncate">{{ exceptionOf(row.latest).message }}</span>
          <span class="block truncate text-xs text-zinc-500 dark:text-zinc-400">{{ row.key }}</span>
        </template>
        <template #cell-kind="{ row }"><Pill tone="bad">{{ exceptionOf(row.latest).kind }}</Pill></template>
        <template #cell-count="{ row }">
          <span class="inline-flex items-center gap-2">
            <span class="hidden h-1 w-16 overflow-hidden rounded-full bg-zinc-100 sm:inline-block dark:bg-zinc-800" aria-hidden="true">
              <span class="block h-full rounded-full bg-rose-500" :style="{ width: `${(row.count / topGroup) * 100}%` }" />
            </span>
            <b class="font-semibold">{{ row.count }}</b>
          </span>
        </template>
        <template #cell-last="{ row }"><span class="text-zinc-500 dark:text-zinc-400"><TimeAgo :at="row.latest.occurred_at" /></span></template>
      </DataTable>
    </section>

    <section v-if="!error || entries.length" class="lk-card">
      <header v-if="groups.length" class="lk-card-header">
        <h2 class="text-sm font-semibold">Every occurrence</h2>
        <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">opens the request or job it happened in</span>
      </header>
      <DataTable
        :columns="columns"
        :rows="visible"
        :row-key="rowKey"
        :to="toBatch"
        :loading="loading"
        filterable
        :filter-placeholder="`Filter these ${title.toLowerCase()}…`"
        :empty="emptyText"
        :label="title"
      >
        <template #cell-flags="{ row }"><Flags :slow="row.tags.includes('slow')" :tags="row.tags" /></template>
        <template #cell-batch="{ row }">
          <RouterLink
            :to="toBatch(row)"
            class="font-mono text-xs text-indigo-600 hover:underline dark:text-indigo-400"
          >{{ row.batch_id.slice(0, 8) }}</RouterLink>
        </template>
        <template #cell-outcome="{ row }">
          <Pill v-if="outcome(row)" :tone="outcome(row).tone">{{ outcome(row).text }}</Pill>
          <span v-else class="text-zinc-500 dark:text-zinc-400">—</span>
        </template>
        <template #cell-kind="{ row }"><Pill tone="bad">{{ exceptionOf(row).kind }}</Pill></template>
        <template #cell-when="{ row }"><span class="text-zinc-500 dark:text-zinc-400"><TimeAgo :at="row.occurred_at" /></span></template>
      </DataTable>
      <LoadMore v-if="next" :loading="more" @more="loadMore" />
    </section>
  </div>
</template>
