<script setup>
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import DataTable from '../components/DataTable.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Pill from '../components/Pill.vue'
import SeverityPill from '../components/SeverityPill.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { count, plural, SEVERITIES } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad } from '../load.js'

const LIMIT = 200
const STATUSES = [
  { key: 'open', label: 'Open' },
  { key: 'resolved', label: 'Resolved' },
  { key: 'ignored', label: 'Ignored' },
  { key: 'all', label: 'All' },
]

// The filters are in the address, so Back and a shared link find them again.
const route = useRoute()
const router = useRouter()
const status = computed(() => String(route.query.status ?? 'open'))
const severity = computed(() => String(route.query.severity ?? ''))
const search = computed(() => String(route.query.q ?? ''))
const setQuery = (patch) => router.replace({ query: { ...route.query, ...patch } })

const q = ref(search.value)
let typing = null
watch(q, (value) => {
  clearTimeout(typing)
  typing = setTimeout(() => setQuery({ q: value.trim() || undefined }), 300)
})
watch(search, (value) => {
  if (value !== q.value.trim()) q.value = value
})
onBeforeUnmount(() => clearTimeout(typing))

// Every case matching the severity and search, whatever its status: the
// counts on the status buttons come from it, and the status filters it.
const all = ref([])
const { loading, error, load: loadPage } = useLoad()
const load = (how) =>
  loadPage(
    () => api.cases({ status: 'all', severity: severity.value, q: search.value, limit: LIMIT }),
    (page) => (all.value = page.data),
    how,
  )
watch(
  [severity, search],
  () => {
    loading.value = true
    all.value = []
    load()
  },
  { immediate: true },
)
usePolling(() => (acting.value ? undefined : load()), 15_000)
const capped = computed(() => all.value.length >= LIMIT)

const counts = computed(() => {
  const out = { open: 0, resolved: 0, ignored: 0, all: all.value.length }
  for (const c of all.value) out[c.status] += 1
  return out
})
const rows = computed(() => (status.value === 'all' ? all.value : all.value.filter((c) => c.status === status.value)))

// Bulk selection, kept to the rows still on screen.
const picked = ref(new Set())
const selected = computed(() => rows.value.map((c) => c.id).filter((id) => picked.value.has(id)))
function toggle(id) {
  if (!picked.value.delete(id)) picked.value.add(id)
}
const allSelected = computed(() => rows.value.length > 0 && selected.value.length === rows.value.length)
function toggleAll() {
  picked.value = new Set(allSelected.value ? [] : rows.value.map((c) => c.id))
}

const acting = ref(false)
const failed = ref(null)
const notice = ref('')
const DONE = { resolve: 'Resolved', ignore: 'Ignored' }
async function act(action) {
  const ids = selected.value
  if (!ids.length || acting.value) return
  acting.value = true
  failed.value = null
  notice.value = ''
  let done = 0
  for (const id of ids) {
    try {
      const { data } = await api.actOnCase(id, { action })
      all.value = all.value.map((c) => (c.id === id ? data : c))
      picked.value.delete(id)
      done += 1
    } catch (e) {
      failed.value = e
    }
  }
  acting.value = false
  if (done) notice.value = `${DONE[action]} ${plural(done, 'case')}.`
  // A refresh that was already on its way holds them as they were before.
  load({ quiet: true })
}
// The ones that failed stay selected, so trying again is one press.
const left = computed(() => `${plural(selected.value.length, 'case')} could not be changed, and ${selected.value.length === 1 ? 'is' : 'are'} still selected.`)

const columns = [
  { key: 'select', label: 'Select', hiddenLabel: true, text: () => '' },
  { key: 'severity', label: 'Severity', sortable: true, value: (c) => SEVERITIES.indexOf(c.severity), text: (c) => c.severity },
  { key: 'title', label: 'Case', sortable: true, primary: true, text: (c) => `${c.title} ${c.failure_kind || ''} ${c.key}` },
  { key: 'occurrences', label: 'Seen', sortable: true, align: 'right', title: 'Occurrences' },
  { key: 'users', label: 'Users', sortable: true, align: 'right', value: (c) => c.users.length, title: 'Affected users' },
  { key: 'first_seen', label: 'First seen', sortable: true },
  { key: 'last_seen', label: 'Last seen', sortable: true },
  { key: 'sources', label: 'Where', value: (c) => c.sources.join(' ') },
]
</script>

<template>
  <div class="space-y-5">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Cases</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">Every distinct failure, grouped by fingerprint. Resolve one, and it comes back as a regression if it happens again.</p>
    </div>

    <div class="flex flex-wrap items-center gap-2">
      <div class="flex flex-wrap gap-1" role="group" aria-label="Status">
        <button
          v-for="s in STATUSES"
          :key="s.key"
          type="button"
          class="lk-btn"
          :class="status === s.key ? 'border-indigo-500 bg-indigo-50 text-indigo-700 dark:border-indigo-400 dark:bg-indigo-500/10 dark:text-indigo-300' : ''"
          :aria-pressed="status === s.key"
          @click="setQuery({ status: s.key === 'open' ? undefined : s.key })"
        >
          {{ s.label }}
          <span class="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">{{ counts[s.key] }}{{ capped ? '+' : '' }}</span>
        </button>
      </div>
      <select :value="severity" class="lk-input w-auto" aria-label="Minimum severity" @change="setQuery({ severity: $event.target.value || undefined })">
        <option value="">Any severity</option>
        <option v-for="s in SEVERITIES" :key="s" :value="s">{{ s }} and up</option>
      </select>
      <input v-model="q" type="search" class="lk-input min-w-0 flex-1 sm:max-w-xs" placeholder="Search cases…" aria-label="Search cases" />
    </div>

    <ErrorBox :error="error" what="Could not load the cases." :retry="load" />
    <ErrorBox :error="failed" :what="left" />

    <section v-if="!error || all.length" class="lk-card">
      <header class="lk-card-header">
        <label class="inline-flex items-center gap-2 text-sm">
          <input type="checkbox" class="size-4 accent-indigo-600" :checked="allSelected" :disabled="!rows.length" @change="toggleAll" />
          <span>{{ selected.length ? `${selected.length} selected` : 'Select all' }}</span>
        </label>
        <button type="button" class="lk-btn" :aria-disabled="!selected.length || acting" @click="act('resolve')">Resolve selected</button>
        <button type="button" class="lk-btn" :aria-disabled="!selected.length || acting" @click="act('ignore')">Ignore selected</button>
        <span class="text-xs text-zinc-500 dark:text-zinc-400" role="status">{{ notice }}</span>
        <span v-if="capped" class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">the first {{ LIMIT }} only: search to narrow it</span>
      </header>
      <DataTable
        :columns="columns"
        :rows="rows"
        :row-key="(c) => c.id"
        :to="(c) => ({ name: 'case', params: { id: c.id } })"
        :initial-sort="{ key: 'last_seen', dir: 'desc' }"
        :empty="status === 'open' ? 'No open cases.' : 'No cases here.'"
        :loading="loading"
        label="cases"
      >
        <template #cell-select="{ row }">
          <label class="inline-flex items-center gap-2 text-xs text-zinc-600 dark:text-zinc-400">
            <input
              type="checkbox"
              class="size-4 accent-indigo-600"
              :checked="picked.has(row.id)"
              :aria-label="`Select ${row.title}`"
              @click.stop
              @change="toggle(row.id)"
            />
            <span class="md:hidden" aria-hidden="true">Select</span>
          </label>
        </template>
        <template #cell-severity="{ row }"><SeverityPill :severity="row.severity" /></template>
        <template #cell-title="{ row }">
          <span class="block truncate font-mono text-[12.5px] text-zinc-900 dark:text-zinc-100">{{ row.title }}</span>
          <span class="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs text-zinc-500 dark:text-zinc-400">
            <span v-if="row.failure_kind" class="truncate">{{ row.failure_kind }}</span>
            <Pill v-if="row.regressions" tone="warn">regressed ×{{ row.regressions }}</Pill>
            <Pill v-if="status === 'all' && row.status !== 'open'">{{ row.status }}</Pill>
          </span>
        </template>
        <template #cell-occurrences="{ row }">{{ count(row.occurrences) }}</template>
        <template #cell-users="{ row }">{{ row.users.length }}</template>
        <template #cell-first_seen="{ row }"><TimeAgo :at="row.first_seen" /></template>
        <template #cell-last_seen="{ row }"><TimeAgo :at="row.last_seen" /></template>
        <template #cell-sources="{ row }">
          <span class="block max-w-40 truncate font-mono text-xs text-zinc-600 dark:text-zinc-400" :title="row.sources.join('\n')">
            {{ row.sources[0] || '—' }}<template v-if="row.sources.length > 1"> +{{ row.sources.length - 1 }}</template>
          </span>
        </template>
      </DataTable>
    </section>
  </div>
</template>
