<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'

import AggregateCard from '../components/AggregateCard.vue'
import BatchList from '../components/BatchList.vue'
import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LineChart from '../components/LineChart.vue'
import Pill from '../components/Pill.vue'
import Sparkline from '../components/Sparkline.vue'
import StatTile from '../components/StatTile.vue'
import { api } from '../api.js'
import { countLines, timeLines } from '../charts.js'
import { config } from '../config.js'
import { bucket, count, issueRoute, percent, plural, rate, time, totals, TYPES } from '../format.js'
import { insightRoute, sentence } from '../insights.js'
import { mergePulse, usePolling } from '../live.js'
import { useLoad } from '../load.js'
import { followsNow, useRange } from '../range.js'
import { recall, remember } from '../stored.js'

const CARDS = [
  { id: 'routes', title: 'Slowest routes', type: 'request', order: 'max', hint: 'by worst time', keyLabel: 'Route' },
  { id: 'queries', title: 'Slowest queries', type: 'query', order: 'max', hint: 'by worst time', keyLabel: 'Query' },
  { id: 'exceptions', title: 'Most frequent exceptions', type: 'exception', order: 'count', hint: 'by count', timed: false, keyLabel: 'Exception' },
  { id: 'jobs', title: 'Slowest jobs', type: 'job', order: 'max', hint: 'by worst time', keyLabel: 'Job' },
  { id: 'http', title: 'Slowest outgoing requests', type: 'http_client', order: 'max', hint: 'by worst time', keyLabel: 'Request' },
]
const requestsOf = (row) => ({ to: { name: 'batches', query: { kind: 'request', route: row.key } }, label: 'Requests →' })

const { range, rangeId, inWindow, currentRange } = useRange()

// --- Insight thresholds: the server's, unless this browser has its own.

const SETTINGS_KEY = 'lookout.insights'
// The largest each one may be (`http/params.rs`, insights_query).
const FIELDS = [
  { key: 'window', label: 'Window (minutes)', max: 10_080 },
  { key: 'min', label: 'Minimum count', max: 1_000_000 },
  { key: 'change', label: 'Change (%)', max: 10_000 },
  { key: 'forecast', label: 'Forecast buckets', max: 100 },
]
const defaults = Object.fromEntries(FIELDS.map(({ key }) => [key, config.insights[key]]))
function storedSettings() {
  const saved = recall(SETTINGS_KEY)
  const usable = FIELDS.filter(({ key, max }) => Number.isInteger(saved?.[key]) && saved[key] > 0 && saved[key] <= max)
  return { ...defaults, ...Object.fromEntries(usable.map(({ key }) => [key, saved[key]])) }
}
const settings = reactive(storedSettings())
const draft = reactive({ ...settings })
const customised = computed(() => FIELDS.some(({ key }) => settings[key] !== defaults[key]))
const settingsOpen = ref(false)
const settingsRoot = ref(null)
const settingsButton = ref(null)

function toggleSettings() {
  Object.assign(draft, settings)
  settingsOpen.value = !settingsOpen.value
}
async function closeSettings() {
  settingsOpen.value = false
  await nextTick()
  settingsButton.value.focus()
}
// The form checks each number itself, and says which one is out of range.
function saveSettings() {
  Object.assign(settings, draft)
  remember(SETTINGS_KEY, customised.value ? settings : null)
  closeSettings()
  load()
}
function resetSettings() {
  Object.assign(draft, defaults)
  saveSettings()
}
function onOutside(event) {
  if (settingsOpen.value && !settingsRoot.value.contains(event.target)) settingsOpen.value = false
}
onMounted(() => document.addEventListener('mousedown', onOutside))
onBeforeUnmount(() => document.removeEventListener('mousedown', onOutside))

// --- Data.

const rows = ref({})
const failures = ref([])
const series = reactive({ request: null, exception: null, job: null })
const { loading, error, load: loadNumbers } = useLoad()

const insights = ref([])
const insightsEnabled = ref(config.insights.enabled)
const { loading: insightsLoading, error: insightsError, load: loadAnswer } = useLoad()
const loadInsights = () =>
  loadAnswer(
    () => api.insights({ ...settings, limit: 20 }),
    (answer) => {
      insights.value = answer.data
      insightsEnabled.value = answer.enabled
    },
  )

function load() {
  const { since, until, period } = currentRange()
  const forecast = config.insights.enabled && followsNow(range.value) ? settings.forecast : 0
  const points = { since, until, period, forecast }
  return Promise.all([
    loadInsights(),
    loadNumbers(
      () =>
        Promise.all([
          Promise.all(CARDS.map((card) => api.aggregates(card.type, { period, since, until, order: card.order, limit: 8 }))),
          api.batches({ exception: true, limit: 8 }),
          api.series('request', points),
          api.series('exception', points),
          api.series('job', points),
        ]),
      ([aggregates, failed, request, exception, job]) => {
        rows.value = Object.fromEntries(CARDS.map((card, i) => [card.id, aggregates[i].data]))
        failures.value = failed.data
        Object.assign(series, { request, exception, job })
      },
    ),
  ])
}
// Another window: nothing of the last one stays under the new heading.
function start() {
  loading.value = true
  rows.value = {}
  Object.assign(series, { request: null, exception: null, job: null })
  load()
}
watch(rangeId, start, { immediate: true })
// The totals and charts move with every pulse, in place; the cards, the
// failures and the insights reload at most every five seconds.
usePolling(load, 10_000, {
  on: 'both',
  onPulse: (pulse) => {
    if (!followsNow(range.value)) return
    for (const type of ['request', 'exception', 'job']) mergePulse(series[type], pulse, type, range.value.period)
  },
})
// Nothing came: say that, rather than draw it as zeros.
const nothing = computed(() => error.value && !series.request)

// --- Headline numbers.

const sum = (s) => totals(s ? s.data : [])
const requestTotals = computed(() => sum(series.request))
const exceptionTotals = computed(() => sum(series.exception))
const jobTotals = computed(() => sum(series.job))
const counts = (s) => (s ? s.data.map((p) => p.count) : [])

// --- Charts. Throughput and time share one: requests per minute on the left
// axis; on the right the average and each bucket's p90, p95 and p99.

const requestChart = computed(() => [
  ...countLines(series.request, { label: 'Requests / min', ahead: 'Throughput forecast', color: 'indigo', per: 60 / range.value.period }),
  ...timeLines(series.request, { label: 'Avg request time', ahead: 'Time forecast', color: 'emerald', p90: 'zinc', axis: 'right' }),
])
const exceptionChart = computed(() => countLines(series.exception, { label: 'Exceptions', color: 'rose' }))
const jobChart = computed(() => countLines(series.job, { label: 'Jobs run', color: 'amber' }))
const jobTimeChart = computed(() => timeLines(series.job, { label: 'Avg job time' }).filter((line) => !line.label.startsWith('p')))
const bucketLabel = computed(() => bucket(range.value.period))

const SEVERITY = { bad: 'bad', notice: 'warn', good: 'ok' }
</script>

<template>
  <div class="space-y-6">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Dashboard</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">
        What was slowest and what failed most. These are totals over everything, including the requests and jobs that were not kept.
      </p>
    </div>

    <ErrorBox :error="error" what="Could not load these numbers." :retry="load" />

    <template v-if="!nothing">
    <div class="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4 2xl:grid-cols-7">
      <StatTile label="Requests" :value="count(requestTotals.count)" :hint="inWindow" :loading="loading">
        <Sparkline :points="counts(series.request)" color="indigo" />
      </StatTile>
      <StatTile label="Throughput" :value="`${rate(requestTotals.count / range.minutes)}/min`" hint="requests per minute, averaged" :loading="loading" />
      <StatTile label="Avg request" :value="time(requestTotals.count ? requestTotals.average_us : null)" hint="mean time per request" :loading="loading" />
      <StatTile label="Worst request" :value="time(requestTotals.count ? requestTotals.max_us : null)" hint="the single slowest" :loading="loading" />
      <StatTile
        label="Exceptions"
        :value="count(exceptionTotals.count)"
        :tone="exceptionTotals.count ? 'bad' : 'neutral'"
        :hint="requestTotals.count ? `${percent((exceptionTotals.count * 100) / requestTotals.count)} of requests` : 'no requests to compare'"
        :loading="loading"
      >
        <Sparkline :points="counts(series.exception)" color="rose" />
      </StatTile>
      <StatTile label="Jobs run" :value="count(jobTotals.count)" :hint="`${rate(jobTotals.count / range.minutes)}/min`" :loading="loading">
        <Sparkline :points="counts(series.job)" color="amber" />
      </StatTile>
      <StatTile label="Avg job time" :value="time(jobTotals.count ? jobTotals.average_us : null)" :hint="jobTotals.count ? `worst ${time(jobTotals.max_us)}` : 'no jobs ran'" :loading="loading" />
    </div>

    <div class="grid gap-4 md:grid-cols-2">
      <section class="lk-card min-w-0 md:col-span-2">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Requests</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">per minute on the left; average, p90, p95 and p99 on the right · {{ bucketLabel }} buckets · dashed: forecast</span>
        </header>
        <div class="p-4">
          <LineChart label="Requests" :series="requestChart" :format="rate" :format-right="time" :height="200" />
        </div>
      </section>
      <section class="lk-card min-w-0">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Exceptions</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">per {{ bucketLabel }} · dashed: forecast</span>
        </header>
        <div class="p-4"><LineChart label="Exceptions" :series="exceptionChart" :format="count" :height="160" /></div>
      </section>
      <section class="lk-card min-w-0">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Jobs</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">runs per {{ bucketLabel }}, then avg time · dashed: forecast</span>
        </header>
        <div class="space-y-3 p-4">
          <div>
            <h3 class="lk-th mb-1">Runs</h3>
            <LineChart label="Jobs run" :series="jobChart" :format="count" :height="110" />
          </div>
          <div>
            <h3 class="lk-th mb-1">Avg job time</h3>
            <LineChart label="Average job time" :series="jobTimeChart" :format="time" :height="110" />
          </div>
        </div>
      </section>
    </div>

    <section class="lk-card overflow-visible">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">Insights</h2>
        <span class="text-xs text-zinc-500 dark:text-zinc-400">
          last {{ settings.window }} min vs the {{ settings.window }} before<template v-if="customised"> · your thresholds</template>
        </span>
        <div ref="settingsRoot" class="relative ml-auto" @keydown.esc="settingsOpen && closeSettings()">
          <button
            ref="settingsButton"
            type="button"
            class="lk-btn px-2"
            :aria-expanded="settingsOpen"
            :aria-controls="settingsOpen ? 'insight-settings' : undefined"
            aria-label="Insight thresholds"
            title="Insight thresholds"
            @click="toggleSettings"
          >
            <svg viewBox="0 0 20 20" class="size-4" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
              <path d="M3 5h8M15 5h2M3 10h2M9 10h8M3 15h10M17 15h0" />
              <circle cx="13" cy="5" r="2" /><circle cx="7" cy="10" r="2" /><circle cx="15" cy="15" r="2" />
            </svg>
            <span class="hidden sm:inline">Thresholds</span>
          </button>
          <form
            v-if="settingsOpen"
            id="insight-settings"
            tabindex="-1"
            class="outline-none absolute right-0 z-20 mt-2 w-72 max-w-[calc(100vw-2rem)] space-y-3 rounded-lg border border-zinc-200 bg-white p-4 shadow-lg dark:border-zinc-700 dark:bg-zinc-900"
            @submit.prevent="saveSettings"
          >
            <p class="text-xs text-zinc-500 dark:text-zinc-400">Kept in this browser. The server's own: {{ defaults.window }} min, {{ defaults.min }}, {{ defaults.change }}%, {{ plural(defaults.forecast, 'bucket') }}.</p>
            <label v-for="field in FIELDS" :key="field.key" class="block text-sm">
              <span class="lk-th">{{ field.label }}</span>
              <input v-model.number="draft[field.key]" type="number" inputmode="numeric" required min="1" :max="field.max" step="1" class="lk-input mt-1" />
            </label>
            <div class="flex gap-2">
              <button type="submit" class="lk-btn">Apply</button>
              <button type="button" class="lk-btn" @click="resetSettings">Defaults</button>
            </div>
          </form>
        </div>
      </header>
      <div v-if="insightsError" class="p-4"><ErrorBox :error="insightsError" what="Could not load the insights." :retry="loadInsights" /></div>
      <Empty v-else-if="!insightsEnabled">Insights are off (LOOKOUT_INSIGHTS_ENABLED).</Empty>
      <Empty v-else-if="!insights.length">{{ insightsLoading ? 'Loading…' : 'Nothing has changed enough to mention.' }}</Empty>
      <ul v-else class="divide-y divide-zinc-100 dark:divide-zinc-800">
        <li v-for="(i, n) in insights" :key="`${i.kind}:${i.type}:${i.key}:${n}`">
          <RouterLink
            :to="insightRoute(i)"
            class="flex items-start gap-3 px-4 py-2.5 text-sm hover:bg-zinc-50 focus-visible:bg-zinc-50 focus-visible:outline-none dark:hover:bg-zinc-800/50 dark:focus-visible:bg-zinc-800/50"
          >
            <Pill :tone="SEVERITY[i.severity]" class="mt-0.5">{{ i.severity }}</Pill>
            <span class="min-w-0 flex-1 break-words">{{ sentence(i, settings.window) }}</span>
            <span class="hidden shrink-0 text-xs text-zinc-500 sm:inline dark:text-zinc-400">{{ TYPES[i.type] || i.type }}</span>
          </RouterLink>
        </li>
      </ul>
    </section>

    <div class="grid gap-4 xl:grid-cols-2">
      <AggregateCard
        v-for="card in CARDS"
        :key="card.id"
        :title="card.title"
        :hint="card.hint"
        :order="card.order"
        :timed="card.timed !== false"
        :key-label="card.keyLabel"
        :rows="rows[card.id] || []"
        :link="(row) => issueRoute(card.type, row.key)"
        :secondary="card.type === 'request' ? requestsOf : null"
        :loading="loading"
      />
    </div>

    <section class="lk-card">
      <header class="lk-card-header">
        <h2 class="text-sm font-semibold">Recent failures</h2>
        <RouterLink
          :to="{ name: 'batches', query: { kind: 'request', exception: '1' } }"
          class="ml-auto text-xs font-medium text-indigo-600 hover:underline dark:text-indigo-400"
        >All failed requests →</RouterLink>
      </header>
      <BatchList :batches="failures" :loading="loading" empty="No failures recorded." label="Recent failures" />
    </section>
    </template>
  </div>
</template>
