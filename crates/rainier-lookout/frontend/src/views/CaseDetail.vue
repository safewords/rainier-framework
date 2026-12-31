<script setup>
import { computed, inject, nextTick, ref } from 'vue'

import DataTable from '../components/DataTable.vue'
import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import LineChart from '../components/LineChart.vue'
import LoadMore from '../components/LoadMore.vue'
import Pill from '../components/Pill.vue'
import SeverityPill from '../components/SeverityPill.vue'
import StackTrace from '../components/StackTrace.vue'
import StatTile from '../components/StatTile.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { countLines } from '../charts.js'
import { absolute, ago, bucket, count, duration, familyId, issueRoute, SEVERITIES } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad, usePages } from '../load.js'
import { usePageTitle } from '../title.js'

const props = defineProps({ id: { type: String, required: true } })
const now = inject('now')

const kase = ref(null)
const family = computed(() => familyId('exception', kase.value.key))
const { loading, error, load: loadAnswer } = useLoad()
const loadCase = (how) =>
  loadAnswer(
    async () => (await api.kase(props.id)).data,
    (found) => (kase.value = found),
    how,
  )

const series = ref(null)
const { error: seriesError, load: loadPoints } = useLoad()
const loadSeries = () =>
  loadPoints(
    () => api.series('exception', { since: new Date(Date.now() - 7 * 86_400_000).toISOString(), period: 3600, forecast: 0, family: family.value }),
    (answer) => (series.value = answer),
  )

const {
  rows: entries,
  next,
  more,
  loading: entriesLoading,
  error: entriesError,
  start: startEntries,
  refresh: refreshEntries,
  loadMore,
  retry,
} = usePages((before) => api.entries('exception', { family: family.value, limit: 200, before }))

async function start() {
  await loadCase()
  if (!kase.value) return
  loadSeries()
  startEntries()
}
start()

const heading = computed(() => {
  if (kase.value) return kase.value.title
  if (loading.value) return 'Loading…'
  return error.value.status === 404 ? 'No such case' : 'Could not load this case'
})
usePageTitle(() => kase.value && [kase.value.title, 'Cases'])

// --- Acting on it. The note is asked for first, and kept if saving fails.

const acting = ref(false)
const actionError = ref(null)
// The action waiting for its optional note: 'resolve' or 'ignore'.
const pending = ref(null)
const note = ref('')
const noteInput = ref(null)
const severitySelect = ref(null)
const resolveButton = ref(null)
const reopenButton = ref(null)
let opener = null

// Its status, notes and occurrences move as exceptions arrive and as other
// people act on it. Not while a note is being written: the form stays put.
usePolling(
  async () => {
    if (pending.value || acting.value) return
    await loadCase({ quiet: true })
    if (kase.value) await Promise.all([loadSeries(), refreshEntries()])
  },
  10_000,
  { on: 'both' },
)

async function ask(action) {
  if (acting.value) return
  opener = document.activeElement
  pending.value = action
  note.value = ''
  await nextTick()
  noteInput.value.focus()
}

// Back to the button that opened it, or, once that is gone, to the one that
// undoes what it did.
async function closeNote() {
  pending.value = null
  await nextTick()
  const back = opener.isConnected ? opener : reopenButton.value
  back.focus()
}

async function confirmPending() {
  const saved = await act({ action: pending.value, note: note.value.trim() || undefined })
  if (saved) closeNote()
}

async function act(what) {
  if (acting.value) return false
  acting.value = true
  actionError.value = null
  // The latest load wins, so one that began before this cannot undo it.
  const saved = await loadAnswer(
    async () => (await api.actOnCase(props.id, what)).data,
    (updated) => (kase.value = updated),
    { quiet: true, failed: (e) => (actionError.value = e) },
  )
  acting.value = false
  return saved && !actionError.value
}

async function reopen() {
  if (await act({ action: 'reopen' })) resolveButton.value.focus()
}

async function setSeverity() {
  await act({ action: 'severity', severity: severitySelect.value.value })
  // Refused, it goes back to what the case still is.
  severitySelect.value.value = kase.value.severity
}

const chart = computed(() => countLines(series.value, { label: 'Occurrences', color: 'rose' }))

const STATUS_TONE = { open: 'bad', resolved: 'ok', ignored: 'neutral' }
const HISTORY = {
  opened: ['Opened', 'bad'],
  escalated: ['Escalated', 'bad'],
  resolved: ['Resolved', 'ok'],
  reopened: ['Reopened', 'warn'],
  regressed: ['Regressed', 'bad'],
  ignored: ['Ignored', 'neutral'],
  severity: ['Severity set', 'accent'],
}
const happened = (h) => HISTORY[h.action] || [h.action, 'neutral']
const DOT = { bad: 'bg-rose-500', ok: 'bg-emerald-500', warn: 'bg-amber-500', accent: 'bg-indigo-500', neutral: 'bg-zinc-400' }
const history = computed(() => kase.value.history.toReversed())

const columns = [
  { key: 'summary', label: 'Occurrence', sortable: true, class: 'font-mono text-[12.5px]' },
  { key: 'time', label: 'When', sortable: true, value: (e) => e.occurred_at, text: (e) => ago(e.occurred_at) },
  { key: 'duration', label: 'Duration', sortable: true, align: 'right', value: (e) => e.duration_us },
  { key: 'batch', label: 'Happened in', title: 'The request, job or command', value: (e) => e.batch_id },
]
</script>

<template>
  <div class="space-y-5">
    <RouterLink :to="{ name: 'cases' }" class="text-sm text-zinc-500 hover:text-indigo-600 dark:text-zinc-400 dark:hover:text-indigo-400">← Cases</RouterLink>

    <div class="space-y-3">
      <div v-if="kase" class="flex flex-wrap items-center gap-2">
        <SeverityPill :severity="kase.severity" />
        <Pill :tone="STATUS_TONE[kase.status]">{{ kase.status }}</Pill>
        <Pill v-if="kase.failure_kind">{{ kase.failure_kind }}</Pill>
        <Pill v-if="kase.regressions" tone="warn">regressed ×{{ kase.regressions }}</Pill>
      </div>
      <h1 class="text-lg font-semibold break-words sm:text-xl" :class="kase ? 'font-mono' : ''">{{ heading }}</h1>
      <template v-if="kase">
        <p class="font-mono text-xs break-all text-zinc-500 dark:text-zinc-400">{{ kase.key }}</p>
        <div class="flex flex-wrap items-center gap-2">
          <button v-if="kase.status !== 'resolved'" ref="resolveButton" type="button" class="lk-btn" :aria-disabled="acting" @click="ask('resolve')">Resolve</button>
          <button v-if="kase.status !== 'open'" ref="reopenButton" type="button" class="lk-btn" :aria-disabled="acting" @click="reopen">Reopen</button>
          <button v-if="kase.status !== 'ignored'" type="button" class="lk-btn" :aria-disabled="acting" @click="ask('ignore')">Ignore</button>
          <label class="inline-flex items-center gap-2 text-sm text-zinc-600 dark:text-zinc-400">
            Severity
            <select ref="severitySelect" class="lk-input w-auto capitalize" :value="kase.severity" @change="setSeverity">
              <option v-for="s in SEVERITIES" :key="s" :value="s">{{ s }}</option>
            </select>
          </label>
          <span v-if="kase.severity_pinned" class="text-xs text-zinc-500 dark:text-zinc-400">set by hand</span>
          <RouterLink
            :to="issueRoute('exception', kase.key)"
            class="ml-auto text-sm text-indigo-600 hover:underline dark:text-indigo-400"
          >Every occurrence, over any range →</RouterLink>
        </div>
        <form v-if="pending" class="lk-card flex flex-col gap-2 p-3 sm:flex-row sm:items-end" @submit.prevent="confirmPending" @keydown.esc="closeNote">
          <label class="flex-1 text-sm">
            <span class="lk-th">{{ pending === 'resolve' ? 'What fixed it? (optional)' : 'Why ignore it? (optional)' }}</span>
            <input
              ref="noteInput"
              v-model="note"
              class="lk-input mt-1 w-full"
              maxlength="2000"
            />
          </label>
          <div class="flex gap-2">
            <button type="submit" class="lk-btn border-indigo-600 bg-indigo-600 text-white hover:bg-indigo-700 aria-disabled:hover:bg-indigo-600 dark:border-indigo-600 dark:bg-indigo-600 dark:text-white dark:hover:bg-indigo-700" :aria-disabled="acting">
              {{ pending === 'resolve' ? 'Resolve case' : 'Ignore case' }}
            </button>
            <button type="button" class="lk-btn" @click="closeNote">Cancel</button>
          </div>
        </form>
        <ErrorBox :error="actionError" what="That was not saved." />
      </template>
      <p v-else-if="error?.status === 404" class="text-sm text-zinc-500 dark:text-zinc-400">It may have been pruned with the requests and jobs it came from.</p>
      <ErrorBox v-else :error="error" :retry="start" />
    </div>

    <template v-if="kase">
      <div class="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5">
        <StatTile label="Occurrences" :value="count(kase.occurrences)" tone="bad" />
        <StatTile label="Affected users" :value="count(kase.users.length)" :hint="kase.users.length ? 'most recent kept' : 'none signed in'" />
        <StatTile label="Regressions" :value="count(kase.regressions)" :tone="kase.regressions ? 'warn' : 'neutral'" />
        <StatTile label="First seen" :value="ago(kase.first_seen, now)" :hint="absolute(kase.first_seen)" />
        <StatTile label="Last seen" :value="ago(kase.last_seen, now)" :hint="absolute(kase.last_seen)" />
      </div>

      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Occurrences over 7 days</h2>
          <span v-if="series" class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">{{ bucket(series.period) }} buckets</span>
        </header>
        <div class="p-4">
          <ErrorBox v-if="seriesError" :error="seriesError" what="Could not load these numbers." :retry="loadSeries" />
          <Empty v-else-if="!series">Loading…</Empty>
          <LineChart v-else label="Occurrences" :series="chart" :format="count" :height="160" />
        </div>
      </section>

      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">Where</h2></header>
        <div class="p-4"><StackTrace :frames="kase.frames" /></div>
      </section>

      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">Affected</h2></header>
        <div class="grid gap-6 p-4 sm:grid-cols-2">
          <div class="min-w-0">
            <h3 class="lk-th">Routes and jobs</h3>
            <ul v-if="kase.sources.length" class="mt-1.5 space-y-1">
              <li v-for="s in kase.sources" :key="s" class="font-mono text-[12.5px] break-all">{{ s }}</li>
            </ul>
            <p v-else class="mt-1.5 text-sm text-zinc-500 dark:text-zinc-400">—</p>
          </div>
          <div class="min-w-0">
            <h3 class="lk-th">Users</h3>
            <ul v-if="kase.users.length" class="mt-1.5 flex flex-wrap gap-1">
              <li v-for="u in kase.users" :key="u"><Pill>user {{ u }}</Pill></li>
            </ul>
            <p v-else class="mt-1.5 text-sm text-zinc-500 dark:text-zinc-400">No signed-in user was affected.</p>
          </div>
        </div>
      </section>

      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Traces</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">every occurrence kept. Open one for its full trace</span>
        </header>
        <div v-if="kase.recent_batches.length" class="flex flex-wrap items-center gap-2 border-b border-zinc-200 px-4 py-2.5 text-xs dark:border-zinc-800">
          <span class="lk-th">Recent occurrences</span>
          <RouterLink
            v-for="b in kase.recent_batches"
            :key="b"
            :to="{ name: 'batch', params: { id: b } }"
            class="rounded font-mono text-indigo-600 hover:underline dark:text-indigo-400"
          >{{ b.slice(0, 8) }}</RouterLink>
          <RouterLink
            v-if="kase.first_batch_id"
            :to="{ name: 'batch', params: { id: kase.first_batch_id } }"
            class="ml-auto text-indigo-600 hover:underline dark:text-indigo-400"
          >first occurrence →</RouterLink>
        </div>
        <div v-if="entriesError" class="p-4"><ErrorBox :error="entriesError" what="Could not load the occurrences." :retry="retry" /></div>
        <DataTable
          v-if="!entriesError || entries.length"
          :columns="columns"
          :rows="entries"
          :row-key="(e) => `${e.batch_id}/${e.id}`"
          :to="(e) => ({ name: 'batch', params: { id: e.batch_id } })"
          filterable
          :initial-sort="{ key: 'time', dir: 'desc' }"
          empty="No occurrences kept. They may have been pruned."
          :loading="entriesLoading"
          label="occurrences"
        >
          <template #cell-time="{ row }"><TimeAgo :at="row.occurred_at" /></template>
          <template #cell-duration="{ row }">{{ duration(row.duration_us) }}</template>
          <template #cell-batch="{ row }"><span class="font-mono text-xs text-zinc-500 dark:text-zinc-400" :title="row.batch_id">{{ row.batch_id.slice(0, 8) }}</span></template>
        </DataTable>
        <LoadMore v-if="next" :loading="more" @more="loadMore" />
      </section>

      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">History</h2></header>
        <ol class="space-y-3 p-4">
          <li v-for="(h, i) in history" :key="i" class="flex gap-3">
            <span
              class="mt-1.5 size-2 shrink-0 rounded-full"
              :class="DOT[happened(h)[1]]"
              aria-hidden="true"
            />
            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
                <span class="font-semibold">{{ happened(h)[0] }}</span>
                <SeverityPill v-if="h.severity" :severity="h.severity" />
                <span class="text-xs text-zinc-500 dark:text-zinc-400"><TimeAgo :at="h.at" /></span>
              </div>
              <p v-if="h.note" class="mt-0.5 text-sm break-words whitespace-pre-wrap text-zinc-600 dark:text-zinc-400">{{ h.note }}</p>
            </div>
          </li>
        </ol>
      </section>
    </template>
  </div>
</template>
