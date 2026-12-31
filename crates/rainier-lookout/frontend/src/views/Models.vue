<script setup>
// Every model written in the header's window, from the aggregates so every
// write is counted, whether or not what made it was kept; and, for the model
// picked, its recorded changes: each linked to the request or job that
// made it, and to that unit's whole trace (a request and every job it set off).
import { computed, ref, watch } from 'vue'

import DataTable from '../components/DataTable.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LoadMore from '../components/LoadMore.vue'
import Pill from '../components/Pill.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { count, itemRoute, KIND_NAME } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad, usePages } from '../load.js'
import { useRange } from '../range.js'

const props = defineProps({ model: { type: String, default: '' } })
const { range, rangeId, currentRange } = useRange()
// The API counts models up to now, whichever day a custom range ends on.
const overWindow = computed(() => (range.value.preset ? `the last ${range.value.label}` : `the time since ${new Date(range.value.since).toLocaleDateString()}`))

const ACTIONS = ['created', 'updated', 'upserted', 'deleted']
const TONE = { created: 'ok', updated: 'info', upserted: 'accent', deleted: 'bad' }

const models = ref([])
const period = ref(600)
const { loading: loadingModels, error: modelsError, load } = useLoad()
const loadModels = () => {
  const { since, period: wanted } = currentRange()
  return load(
    () => api.models({ since, period: wanted }),
    (answer) => {
      models.value = answer.data
      period.value = answer.period_s
    },
  )
}
watch(
  rangeId,
  () => {
    loadingModels.value = true
    models.value = []
    loadModels()
  },
  { immediate: true },
)

const {
  rows: changes,
  next,
  more,
  loading: loadingChanges,
  error: changesError,
  start,
  refresh,
  loadMore,
  retry,
} = usePages((before) => api.modelChanges(props.model, { before, limit: 50 }))
if (props.model) start()
usePolling(() => Promise.all([loadModels(), props.model && refresh()]), 15_000)

// Counts come in buckets: a model last written in the current one was written
// at most a bucket ago, so show the bucket's end — capped at now — rather
// than its start, which reads up to a bucket too old.
function lastWritten(m) {
  const end = Date.parse(m.last_bucket) + period.value * 1000
  return new Date(Math.min(end, Date.now())).toISOString()
}

const picked = computed(() => models.value.find((m) => m.model === props.model))

const modelColumns = [
  { key: 'model', label: 'Model', sortable: true, primary: true },
  ...ACTIONS.map((action) => ({
    key: action,
    label: action[0].toUpperCase() + action.slice(1),
    sortable: true,
    align: 'right',
    value: (m) => m.actions[action] || 0,
  })),
  { key: 'total', label: 'Writes', sortable: true, align: 'right' },
  { key: 'last_bucket', label: 'Last written', sortable: true },
]

const madeBy = (e) => e.content.batch
const keysOf = (e) => e.content.keys

const changeColumns = [
  { key: 'action', label: 'Action', text: (e) => e.content.action },
  { key: 'keys', label: 'Rows', text: (e) => (keysOf(e) || ['all matching']).join(', ') },
  { key: 'by', label: 'Made by', primary: true, text: (e) => madeBy(e).summary },
  { key: 'trace', label: 'Trace', text: (e) => madeBy(e).trace_id },
  { key: 'occurred_at', label: 'When' },
]
</script>

<template>
  <div class="space-y-5">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Models</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">
        Every model written in {{ overWindow }}: each committed write through any repository or builder. Open one to see its
        changes and what made them.
      </p>
    </div>

    <section v-if="model" class="lk-card">
      <header class="lk-card-header">
        <h2 class="font-mono text-sm font-semibold">{{ model }}</h2>
        <span v-if="picked" class="text-xs text-zinc-500 dark:text-zinc-400">{{ count(picked.total) }} writes in {{ overWindow }}</span>
        <RouterLink
          :to="{ name: 'models' }"
          class="ml-auto text-xs text-zinc-500 hover:text-indigo-600 dark:text-zinc-400 dark:hover:text-indigo-400"
        >Close</RouterLink>
      </header>
      <div v-if="changesError" class="p-4"><ErrorBox :error="changesError" :what="`Could not load the changes to ${model}.`" :retry="retry" /></div>
      <p v-if="!loadingChanges && !changesError && !changes.length && picked" class="px-4 pt-3 text-xs text-zinc-500 dark:text-zinc-400">
        Its writes were counted, but nothing that made them was kept. Outside the local environment Lookout keeps only the
        requests and jobs that failed, were slow or are monitored.
      </p>
      <DataTable
        v-if="!changesError || changes.length"
        :columns="changeColumns"
        :rows="changes"
        :row-key="(e) => e.id"
        :to="(e) => itemRoute({ kind: madeBy(e).kind, id: e.batch_id })"
        :loading="loadingChanges"
        empty="No recorded changes."
        label="changes"
      >
        <template #cell-action="{ row }">
          <Pill :tone="TONE[row.content.action]">{{ row.content.action }}</Pill>
        </template>
        <template #cell-keys="{ row }">
          <span v-if="keysOf(row)" class="block max-w-48 truncate font-mono text-xs" :title="keysOf(row).join(', ')">
            {{ keysOf(row).length === 1 ? `#${keysOf(row)[0]}` : `${keysOf(row).length} rows` }}
          </span>
          <span v-else class="text-xs text-zinc-500 italic dark:text-zinc-400">all matching</span>
        </template>
        <template #cell-by="{ row }">
          <span class="flex min-w-0 items-center gap-1.5">
            <Pill>{{ KIND_NAME[madeBy(row).kind] }}</Pill>
            <span class="truncate font-mono text-[12.5px] text-zinc-900 dark:text-zinc-100">{{ madeBy(row).summary }}</span>
          </span>
        </template>
        <template #cell-trace="{ row }">
          <RouterLink
            v-if="madeBy(row).trace_id"
            :to="{ name: 'batches', query: { trace: madeBy(row).trace_id } }"
            class="font-mono text-xs text-indigo-600 hover:underline dark:text-indigo-400"
            :title="`Every request and job in trace ${madeBy(row).trace_id}`"
          >{{ madeBy(row).trace_id.slice(0, 8) }}…</RouterLink>
        </template>
        <template #cell-occurred_at="{ row }"><TimeAgo :at="row.occurred_at" /></template>
      </DataTable>
      <LoadMore v-if="next" :loading="more" @more="loadMore" />
    </section>
    <ErrorBox :error="modelsError" what="Could not load the models." :retry="loadModels" />

    <section v-if="!modelsError || models.length" class="lk-card">
      <DataTable
        :columns="modelColumns"
        :rows="models"
        :row-key="(m) => m.model"
        :to="(m) => ({ name: 'model', params: { model: m.model } })"
        :initial-sort="{ key: 'total', dir: 'desc' }"
        :loading="loadingModels"
        filterable
        filter-placeholder="Filter models…"
        :empty="`No model was written in ${overWindow}.`"
        label="models"
      >
        <template #cell-model="{ row }">
          <span
            class="block truncate font-mono text-[12.5px]"
            :class="row.model === model ? 'font-semibold text-indigo-700 dark:text-indigo-300' : 'text-zinc-900 dark:text-zinc-100'"
          >{{ row.model }}</span>
        </template>
        <template v-for="action in ACTIONS" :key="action" #[`cell-${action}`]="{ row }">
          <span class="tabular-nums" :class="row.actions[action] ? '' : 'text-zinc-500 dark:text-zinc-400'">{{ count(row.actions[action] || 0) }}</span>
        </template>
        <template #cell-total="{ row }"><span class="tabular-nums font-medium">{{ count(row.total) }}</span></template>
        <template #cell-last_bucket="{ row }">
          <span :title="`Counted in ${period / 60}-minute buckets`"><TimeAgo :at="lastWritten(row)" /></span>
        </template>
      </DataTable>
    </section>
  </div>
</template>
