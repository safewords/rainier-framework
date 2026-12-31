<script setup>
import { computed, ref, watch } from 'vue'
import { useRoute } from 'vue-router'

import DataTable from '../components/DataTable.vue'
import DurationDistribution from '../components/DurationDistribution.vue'
import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LineChart from '../components/LineChart.vue'
import LoadMore from '../components/LoadMore.vue'
import Pill from '../components/Pill.vue'
import StackTrace from '../components/StackTrace.vue'
import StatTile from '../components/StatTile.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { countLines, timeLines } from '../charts.js'
import { exceptionOf } from '../entries.js'
import { bucket, caseId, count, duration, familyId, percentile, rate, totals as totalsOf, TYPES } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad, usePages } from '../load.js'
import { followsNow, useRange } from '../range.js'
import { usePageTitle } from '../title.js'

const props = defineProps({ type: { type: String, required: true }, id: { type: String, default: '' } })
const route = useRoute()
const { range, rangeId, inWindow, currentRange } = useRange()
const what = computed(() => TYPES[props.type] || props.type)

// The family's key: from `?key=` (the earlier links), or looked up from the
// short id in the path. Either way the requests carry the id, never the SQL.
const key = ref(String(route.query.key ?? ''))
const family = props.id || (key.value && familyId(props.type, key.value))
const { loading: finding, error: missing, load: find } = useLoad()
const findKey = () =>
  find(
    async () => key.value || (await api.family(props.type, family)).data.key,
    (found) => (key.value = found),
  )

const series = ref(null)
const { loading: seriesLoading, error: seriesError, load: loadAnswer } = useLoad()
function loadSeries() {
  const { since, until, period } = currentRange()
  return loadAnswer(
    () => api.series(props.type, { since, until, period, family, forecast: followsNow(range.value) ? 6 : 0 }),
    (answer) => (series.value = answer),
  )
}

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
} = usePages((before) => api.entries(props.type, { family, limit: 200, before }))

// An exception's case. None, or none yet, and the page stands without one.
const kase = ref(null)
async function loadCase() {
  if (props.type !== 'exception') return
  kase.value = await api.kase(caseId(key.value)).then(({ data }) => data, () => null)
}

if (family) {
  start()
  loadSeries()
  findKey()
  watch(rangeId, () => {
    seriesLoading.value = true
    series.value = null
    loadSeries()
  })
  watch(key, (found) => found && loadCase(), { immediate: true })
  usePolling(() => Promise.all([loadSeries(), refresh(), key.value && loadCase()]), 10_000, { on: 'both' })
}

const heading = computed(() => {
  if (key.value) return key.value
  if (!family) return 'No family chosen'
  if (finding.value) return 'Loading…'
  return missing.value.status === 404 ? `No such ${props.type.replaceAll('_', ' ')}` : 'Could not load this'
})
usePageTitle(() => key.value && [key.value, what.value])

const totals = computed(() => (series.value ? totalsOf(series.value.data) : null))
const durations = computed(() => entries.value.map((e) => e.duration_us).filter((us) => us !== null))
// Every occurrence in the range, from the aggregates: what the distribution
// is drawn from when it is there, rather than the stored occurrences alone.
const histogram = computed(() => series.value?.histogram ?? {})
const histogramCount = computed(() => Object.values(histogram.value).reduce((a, n) => a + n, 0))
const hasTimes = computed(() => durations.value.length > 0 || totals.value?.sum_us > 0)

const occurrencesChart = computed(() => countLines(series.value, { label: 'Occurrences', color: 'indigo' }))
const averageChart = computed(() => timeLines(series.value, { label: 'Average' }))
/** The x range both charts share: the first bucket to the last forecast one. */
const xDomain = computed(() => {
  const [first, last] = [series.value.data[0], [...series.value.data, ...series.value.forecast].at(-1)]
  return first === last ? null : [first.bucket_start, last.bucket_start]
})

// p50 to p99 over the whole range, from the series' histograms: every
// occurrence counted, not the stored ones (mostly the slow, in production).
// The occurrences loaded are the fallback for a range recorded before
// buckets kept histograms.
const percentiles = computed(() =>
  [50, 90, 95, 99].map((p) => {
    const value = series.value?.percentiles[`p${p}_us`]
    if (typeof value === 'number') return { label: `p${p}`, value, hint: `of ${count(totals.value.count)}` }
    const stored = percentile(durations.value, p)
    return { label: `p${p}`, value: stored, hint: stored === null ? 'no durations' : `of ${durations.value.length} loaded` }
  }),
)

const latest = computed(() => entries.value[0])
const exception = computed(() => (props.type === 'exception' && latest.value ? exceptionOf(latest.value) : null))
const calledFrom = computed(() => entries.value.find((e) => e.content?.['code.trace']))

const columns = [
  { key: 'summary', label: 'Summary', sortable: true, class: 'font-mono text-[12.5px]' },
  { key: 'time', label: 'When', sortable: true, value: (e) => e.occurred_at },
  { key: 'duration', label: 'Duration', sortable: true, align: 'right', value: (e) => e.duration_us },
  { key: 'tags', label: 'Tags', value: (e) => e.tags.join(' ') },
]
</script>

<template>
  <div class="space-y-5">
    <RouterLink
      :to="{ name: 'entries', params: { type } }"
      class="text-sm text-zinc-500 hover:text-indigo-600 dark:text-zinc-400 dark:hover:text-indigo-400"
    >← {{ what }}</RouterLink>

    <div class="flex flex-wrap items-start gap-3">
      <div class="min-w-0 flex-1">
        <div class="flex flex-wrap items-center gap-2">
          <Pill tone="accent">{{ type }}</Pill>
          <Pill v-if="kase" :tone="kase.status === 'open' ? 'bad' : 'neutral'">case {{ kase.status }}</Pill>
        </div>
        <h1 class="mt-2 font-mono text-base font-semibold break-all sm:text-lg">{{ heading }}</h1>
      </div>
      <RouterLink v-if="kase" :to="{ name: 'case', params: { id: kase.id } }" class="lk-btn">Case →</RouterLink>
    </div>

    <p v-if="!family" class="text-sm text-zinc-500 dark:text-zinc-400">This page needs a family id in its address. Open one from a list instead.</p>
    <p v-else-if="missing?.status === 404" class="text-sm text-zinc-500 dark:text-zinc-400">It may have been pruned with the requests and jobs it came from.</p>
    <ErrorBox v-else-if="missing" :error="missing" what="Could not look this up." :retry="findKey" />

    <template v-if="key">
      <div class="grid grid-cols-2 gap-3 sm:grid-cols-4 xl:grid-cols-8">
        <StatTile label="Occurrences" :value="count(totals?.count)" :hint="inWindow" :tone="type === 'exception' && totals?.count ? 'bad' : 'neutral'" :loading="seriesLoading" />
        <StatTile label="Per minute" :value="totals ? rate(totals.count / range.minutes) : '—'" hint="averaged" :loading="seriesLoading" />
        <StatTile label="Average" :value="totals?.sum_us ? duration(totals.average_us) : '—'" :loading="seriesLoading" />
        <StatTile label="Worst" :value="totals?.sum_us ? duration(totals.max_us) : '—'" :tone="totals?.max_us > 1_000_000 ? 'warn' : 'neutral'" :loading="seriesLoading" />
        <StatTile v-for="p in percentiles" :key="p.label" :label="p.label" :value="duration(p.value)" :hint="p.hint" :loading="seriesLoading" />
      </div>

      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Over time</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">
            <template v-if="series">{{ bucket(series.period) }} buckets<template v-if="series.forecast.length"> · dashed: forecast</template></template>
          </span>
        </header>
        <div class="p-4">
          <ErrorBox v-if="seriesError" :error="seriesError" what="Could not load these numbers." :retry="loadSeries" />
          <Empty v-else-if="!series">Loading…</Empty>
          <div v-else class="space-y-5">
            <div>
              <h3 class="lk-th mb-1.5">Occurrences per bucket</h3>
              <LineChart label="Occurrences" :series="occurrencesChart" :x-domain="xDomain" :axis-width="56" :format="count" :height="150" />
            </div>
            <div v-if="hasTimes">
              <h3 class="lk-th mb-1.5">Time: average, p90, p95 and p99</h3>
              <LineChart label="Time" :series="averageChart" :x-domain="xDomain" :axis-width="56" :format="duration" :height="130" />
            </div>
          </div>
        </div>
      </section>

      <section v-if="histogramCount > 1 || durations.length > 1" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Durations</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">
            <template v-if="histogramCount">{{ count(histogramCount) }} occurrences in range</template>
            <template v-else>{{ durations.length }} stored occurrences</template>, smoothed, log scale
          </span>
        </header>
        <div class="p-4">
          <DurationDistribution :values="durations" :histogram="histogram" :max="totals?.max_us || null" />
        </div>
      </section>

      <section v-if="exception" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Latest occurrence</h2>
          <Pill v-if="exception.kind" tone="bad">{{ exception.kind }}</Pill>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400"><TimeAgo :at="latest.occurred_at" /></span>
        </header>
        <div class="space-y-4 p-4">
          <p class="font-mono text-[13px] break-words whitespace-pre-wrap">{{ exception.message }}</p>
          <div v-if="exception.sources.length">
            <h3 class="lk-th">Caused by</h3>
            <ol class="mt-1 space-y-1">
              <li v-for="(s, i) in exception.sources" :key="i" class="font-mono text-xs break-words text-zinc-600 dark:text-zinc-400">↳ {{ s }}</li>
            </ol>
          </div>
          <div>
            <h3 class="lk-th mb-1.5">Stack</h3>
            <StackTrace :frames="exception.frames" :backtrace="exception.backtrace" />
          </div>
          <RouterLink
            :to="{ name: 'batch', params: { id: latest.batch_id } }"
            class="inline-block text-sm text-indigo-600 hover:underline dark:text-indigo-400"
          >Open where it happened →</RouterLink>
        </div>
      </section>

      <section v-if="calledFrom" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Called from</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">a slow occurrence, <TimeAgo :at="calledFrom.occurred_at" /></span>
        </header>
        <div class="p-4"><StackTrace :frames="calledFrom.content['code.trace']" /></div>
      </section>

      <ErrorBox :error="error" what="Could not load the occurrences." :retry="retry" />

      <section v-if="!error || entries.length" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Occurrences</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">{{ entries.length }} loaded, newest first</span>
        </header>
        <DataTable
          :columns="columns"
          :rows="entries"
          label="occurrences"
          :row-key="(e) => `${e.batch_id}/${e.id}`"
          :to="(e) => ({ name: 'batch', params: { id: e.batch_id } })"
          filterable
          :initial-sort="{ key: 'time', dir: 'desc' }"
          empty="No occurrences kept."
          :loading="loading"
        >
          <template #cell-time="{ row }"><TimeAgo :at="row.occurred_at" /></template>
          <template #cell-duration="{ row }"><span class="tabular-nums">{{ duration(row.duration_us) }}</span></template>
          <template #cell-tags="{ row }">
            <span class="inline-flex flex-wrap gap-1"><Pill v-for="tag in row.tags" :key="tag">{{ tag }}</Pill></span>
          </template>
        </DataTable>
        <LoadMore v-if="next" :loading="more" @more="loadMore" />
      </section>
    </template>
  </div>
</template>
