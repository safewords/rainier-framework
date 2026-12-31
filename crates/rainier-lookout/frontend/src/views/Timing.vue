<script setup>
import { computed, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import BatchList from '../components/BatchList.vue'
import DataTable from '../components/DataTable.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LineChart from '../components/LineChart.vue'
import Sparkline from '../components/Sparkline.vue'
import StatTile from '../components/StatTile.vue'
import { api } from '../api.js'
import { countLines, timeLines } from '../charts.js'
import { config } from '../config.js'
import { average, bucket, count, histogramPercentile, issueRoute, mergeHistograms, percent, rate, time, totals } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad } from '../load.js'
import { followsNow, useRange } from '../range.js'

// One page per measured kind of work: every distinct job class, or every
// route, with its timing over the whole range — percentiles included, read
// off the histograms the aggregates keep — and the latest batches below.
const props = defineProps({
  type: { type: String, required: true },
})

const KINDS = {
  job: {
    title: 'Jobs',
    blurb: 'Every job class: how often it ran, how long its runs took (percentiles over every run in the range), and where the time went.',
    unit: 'Runs',
    units: 'runs',
    thing: 'Job',
    things: 'job classes',
  },
  request: {
    title: 'Requests',
    blurb: 'Every route: how often it was hit, how long its responses took (percentiles over every request in the range), and where the time went.',
    unit: 'Requests',
    units: 'requests',
    thing: 'Route',
    things: 'routes',
  },
}
const kind = computed(() => KINDS[props.type])

const route = useRoute()
const router = useRouter()
const { range, rangeId, inWindow, overWindow, currentRange } = useRange()
const minutes = computed(() => range.value.minutes)

// Publishing a job is recorded as a job entry too (`dispatch:<name>`); its
// time is the enqueue, not the work, so it stays out unless asked for.
const dispatches = computed(() => route.query.dispatches === '1')
const isDispatch = (key) => key.startsWith('dispatch:')

// The most routes or job classes the API answers with, busiest first.
const LIMIT = 100
const aggregates = ref([])
const series = ref(null)
const batches = ref([])
const { loading, error, load: loadAnswer } = useLoad()

function load() {
  const { since, until, period } = currentRange()
  const { type } = props
  const forecast = config.insights.enabled && followsNow(range.value) ? undefined : 0
  return loadAnswer(
    () =>
      Promise.all([
        api.aggregates(type, { period, since, until, order: 'count', limit: LIMIT }),
        api.series(type, { since, until, period, keys: 50, forecast }),
        api.batches({ kind: type, limit: 50 }),
      ]),
    ([found, points, recent]) => {
      aggregates.value = found.data
      series.value = points
      batches.value = recent.data
    },
  )
}
function start() {
  loading.value = true
  aggregates.value = []
  series.value = null
  load()
}
watch(rangeId, start, { immediate: true })
usePolling(load, 10_000, { on: 'counts' })
const nothing = computed(() => error.value && !series.value)

function toggleDispatches() {
  router.replace({ query: { ...route.query, dispatches: dispatches.value ? undefined : '1' } })
}

// --- Every class, and the totals over them.

const rows = computed(() => aggregates.value.filter((r) => props.type !== 'job' || dispatches.value || !isDispatch(r.key)))
const capped = computed(() => aggregates.value.length >= LIMIT)
// The series counts everything, the rows only the busiest hundred, so the
// totals come from the series unless something is left out of the rows.
const everything = computed(() => rows.value.length === aggregates.value.length)
const overall = computed(() => {
  if (everything.value && series.value) return { ...totals(series.value.data), ...series.value.percentiles }
  const sum = totals(rows.value)
  const histogram = mergeHistograms(rows.value.map((r) => r.histogram))
  return { ...sum, ...Object.fromEntries([50, 90, 95, 99].map((p) => [`p${p}_us`, histogramPercentile(histogram, p, sum.max_us)])) }
})

const trend = (key) => series.value?.keys[key]?.map((p) => p.count)
const share = (r) => (overall.value.sum_us ? (r.sum_us * 100) / overall.value.sum_us : 0)
const pct = (name, hint) => ({
  key: name,
  label: name,
  title: `${hint} (over every one in ${overWindow.value}; to within about 9%)`,
  align: 'right',
  sortable: true,
  value: (r) => r[`${name}_us`],
  text: (r) => time(r[`${name}_us`]),
})

// What tells routes apart, in the room there is beside the latest ones. The
// rest is on each one's own page.
const columns = computed(() => [
  { key: 'key', label: kind.value.thing, sortable: true, value: (r) => r.key, text: (r) => r.key, class: 'font-mono text-[12.5px]' },
  { key: 'count', label: kind.value.unit, title: `How many in ${overWindow.value}`, align: 'right', sortable: true, value: (r) => r.count, text: (r) => count(r.count) },
  { key: 'average', label: 'Avg', title: 'Mean time', align: 'right', sortable: true, value: average, text: (r) => time(average(r)) },
  pct('p95', '1 in 20 took longer'),
  pct('p99', '1 in 100 took longer'),
  { key: 'share', label: 'Share', title: 'Its part of all the time spent in what is shown', sortable: true, value: share, text: (r) => percent(share(r)) },
  { key: 'trend', label: 'Trend', title: `Count per bucket over ${overWindow.value} (the 50 busiest)`, text: () => '' },
])
const countChart = computed(() => countLines(series.value, { label: kind.value.unit, color: 'amber' }))
const timeChart = computed(() => timeLines(series.value, { label: 'Avg' }))
const bucketLabel = computed(() => bucket(range.value.period))
</script>

<template>
  <div class="space-y-6">
    <div class="flex flex-wrap items-end justify-between gap-3">
      <div>
        <h1 class="text-xl font-semibold tracking-tight">{{ kind.title }}</h1>
        <p class="mt-1 max-w-3xl text-sm text-zinc-500 dark:text-zinc-400">{{ kind.blurb }}</p>
      </div>
      <label v-if="type === 'job'" class="flex items-center gap-2 text-sm text-zinc-600 dark:text-zinc-300">
        <input type="checkbox" class="size-4 accent-indigo-600" :checked="dispatches" @change="toggleDispatches" /> Include dispatches
      </label>
    </div>

    <ErrorBox :error="error" :what="`Could not load the ${kind.units}.`" :retry="load" />

    <template v-if="!nothing">

    <section class="space-y-3" aria-label="Over everything">
      <div class="grid grid-cols-2 gap-3 sm:grid-cols-3 xl:grid-cols-5">
        <StatTile :label="kind.unit" :value="count(overall.count)" :hint="inWindow" :loading="loading" />
        <StatTile label="Throughput" :value="`${rate(overall.count / minutes)}/min`" :hint="`${kind.units} per minute, averaged`" :loading="loading" />
        <StatTile label="Avg" :value="time(overall.count ? overall.average_us : null)" hint="mean time" :loading="loading" />
        <StatTile label="Max" :value="time(overall.count ? overall.max_us : null)" hint="the single slowest" :loading="loading" />
        <StatTile label="Time spent" :value="time(overall.sum_us)" :hint="`all ${kind.units} together`" :loading="loading" />
      </div>
      <div class="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <StatTile label="p50" :value="time(overall.p50_us)" :hint="`half the ${kind.units} took less`" :loading="loading" />
        <StatTile label="p90" :value="time(overall.p90_us)" hint="1 in 10 took longer" :loading="loading" />
        <StatTile label="p95" :value="time(overall.p95_us)" hint="1 in 20 took longer" :loading="loading" />
        <StatTile label="p99" :value="time(overall.p99_us)" hint="1 in 100 took longer" :loading="loading" />
      </div>
    </section>

    <section class="lk-card min-w-0">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">{{ kind.unit }} and time over the range</h2>
        <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">
          per {{ bucketLabel }} · dashed: forecast<template v-if="type === 'job' && !dispatches"> · includes dispatches</template>
        </span>
      </header>
      <div class="space-y-3 p-4">
        <div>
          <h3 class="lk-th mb-1">{{ kind.unit }}</h3>
          <LineChart :label="kind.unit" :series="countChart" :format="count" :height="140" />
        </div>
        <div>
          <h3 class="lk-th mb-1">Time: average, p90, p95 and p99</h3>
          <LineChart label="Time" :series="timeChart" :format="time" :height="140" />
        </div>
      </div>
    </section>

    <!-- The routes and the latest requests side by side: what is slow in
         general, and what just happened, without leaving the page. -->
    <div class="grid items-start gap-5 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
    <section class="lk-card min-w-0">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">{{ capped ? `The ${LIMIT} busiest ${kind.things}` : `Every ${kind.thing.toLowerCase()}` }}</h2>
        <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">over {{ overWindow }} · opens its page</span>
      </header>
      <DataTable
        :columns="columns"
        :rows="rows"
        :row-key="(r) => r.key"
        :to="(r) => issueRoute(type, r.key)"
        :initial-sort="{ key: 'share', dir: 'desc' }"
        filterable
        :filter-placeholder="`Filter ${kind.things}…`"
        :loading="loading"
        :empty="`Nothing in ${overWindow}.`"
        :label="kind.title"
      >
        <template #cell-share="{ row }">
          <span class="flex items-center gap-2">
            <span class="h-1.5 w-16 overflow-hidden rounded-full bg-zinc-100 dark:bg-zinc-800" aria-hidden="true">
              <span class="block h-full rounded-full bg-indigo-500" :style="{ width: `${Math.max(1, share(row))}%` }" />
            </span>
            <span class="text-xs tabular-nums">{{ percent(share(row)) }}</span>
          </span>
        </template>
        <template #cell-trend="{ row }">
          <Sparkline v-if="trend(row.key)" :points="trend(row.key)" color="amber" />
          <span v-else class="text-xs text-zinc-500 dark:text-zinc-400" title="Only the 50 busiest carry a trend">—</span>
        </template>
      </DataTable>
    </section>

    <section class="lk-card min-w-0">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">Latest {{ kind.units }}</h2>
        <router-link
          :to="{ name: 'batches', query: { kind: type } }"
          class="ml-auto text-xs text-indigo-600 hover:underline dark:text-indigo-400"
        >all, with filters →</router-link>
      </header>
      <BatchList :batches="batches" :loading="loading" :label="`Latest ${kind.units}`" :empty="`No ${kind.units} recorded.`" />
    </section>
    </div>
    </template>
  </div>
</template>
