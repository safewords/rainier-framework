<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import ConfirmDialog from './components/ConfirmDialog.vue'
import RangePicker from './components/RangePicker.vue'
import { api } from './api.js'
import { config } from './config.js'
import { createLive, createStream } from './live.js'
import { useRange } from './range.js'
import { RANGES } from './format.js'

const live = createLive()
const stream = createStream(live)
const now = ref(Date.now())
const ticker = setInterval(() => (now.value = Date.now()), 1000)
onBeforeUnmount(() => {
  clearInterval(ticker)
  stream.dispose()
})
provide('live', live)
provide('stream', stream)
provide('now', now)

// Bumped after a clear, so the current view remounts and reloads.
const generation = ref(0)

const route = useRoute()
const { range } = useRange()
// A page is its path. What it reads from the query it watches: made anew on
// every query, it would lose the filter being typed in and flash "Loading…".
// One family's page is the exception, as an earlier link names it in `?key=`.
const pageKey = computed(() => [generation.value, route.path, route.name === 'issue' ? route.query.key : ''].join(':'))
function setRange(key) {
  const query = { ...route.query }
  delete query.from
  delete query.to
  query.range = key
  router.replace({ query })
}
function applyCustom({ from, to }) {
  router.replace({ query: { ...route.query, range: 'custom', from, to } })
}
const menu = ref(false)
const menuButton = ref(null)
function closeMenu() {
  menu.value = false
  menuButton.value.focus()
}
watch(() => route.fullPath, () => {
  menu.value = false
  searchOpen.value = false
  notice.value = null
})

const sections = [
  {
    title: null,
    items: [
      { label: 'Dashboard', to: { name: 'dashboard' }, match: (r) => r.name === 'dashboard' },
      { label: 'Cases', to: { name: 'cases' }, match: (r) => r.name === 'cases' || r.name === 'case' },
      { label: 'Requests', to: { name: 'requests' }, match: (r) => r.name === 'requests' || (r.name === 'batches' && (r.query.kind || 'request') === 'request') },
      { label: 'Jobs', to: { name: 'jobs' }, match: (r) => r.name === 'jobs' || (r.name === 'batches' && r.query.kind === 'job') },
      { label: 'Models', to: { name: 'models' }, match: (r) => r.name === 'models' || r.name === 'model' },
    ],
  },
  {
    title: 'Other work',
    items: [
      ['command', 'Commands'],
      ['scheduled_task', 'Scheduled tasks'],
      ['other', 'Other'],
    ].map(([kind, label]) => ({
      label,
      to: { name: 'batches', query: { kind } },
      match: (r) => r.name === 'batches' && (r.query.kind || 'request') === kind,
    })),
  },
  {
    // Real user monitoring, kept apart: what pages did in visitors' browsers,
    // and the API calls as those browsers saw them.
    title: 'Browser',
    items: [
      { label: 'Sessions', to: { name: 'sessions' }, match: (r) => r.name === 'sessions' || r.name === 'session' },
      ...[
        ['page', 'Page views'],
        ['browser', 'API calls'],
      ].map(([kind, label]) => ({
        label,
        to: { name: 'batches', query: { kind } },
        match: (r) => r.name === 'batches' && r.query.kind === kind,
      })),
    ],
  },
  {
    title: 'Entries',
    items: [
      ['exception', 'Exceptions'],
      ['query', 'Queries'],
      ['slow', 'Slow'],
      ['n_plus_one', 'N+1 queries'],
      ['http_client', 'Outgoing HTTP'],
      ['cache', 'Cache'],
      ['job', 'Queued jobs'],
      ['log', 'Logs'],
      ['mail', 'Mail'],
      ['notification', 'Notifications'],
      ['event', 'Events'],
      ['view', 'Views'],
      ['auth_attempt', 'Auth attempts'],
    ].map(([type, label]) => ({
      label,
      to: { name: 'entries', params: { type } },
      match: (r) => r.name === 'entries' && r.params.type === type,
    })),
  },
  {
    title: 'Lookout',
    items: [
      { label: 'Status', to: { name: 'status' }, match: (r) => r.name === 'status' },
      { label: 'MCP', to: { name: 'mcp' }, match: (r) => r.name === 'mcp' },
    ],
  },
]

const asking = ref(false)
const clearing = ref(false)
const notice = ref(null)
function askToClear() {
  notice.value = null
  asking.value = true
}
async function clear() {
  clearing.value = true
  try {
    await api.clear()
    notice.value = { tone: 'ok', text: 'Everything recorded was deleted.' }
    generation.value += 1
  } catch (error) {
    notice.value = { tone: 'bad', text: `Nothing was deleted. ${error.message}` }
  } finally {
    clearing.value = false
    asking.value = false
  }
}

const environment = computed(() => config.environment)

// --- Global search: `/` focuses it; on a phone it hides behind an icon.
const router = useRouter()
const search = ref('')
const searchOpen = ref(false)
const searchInput = ref(null)
const mobileSearchInput = ref(null)
const searchButton = ref(null)
watch(
  () => [route.name, route.query.q],
  ([name, q]) => {
    if (name === 'search') search.value = String(q ?? '')
  },
  { immediate: true },
)
function submitSearch() {
  const q = search.value.trim()
  if (!q) return
  searchOpen.value = false
  router.push({ name: 'search', query: { q } })
}
const wideHeader = () => window.matchMedia('(min-width: 40rem)').matches
async function focusSearch() {
  if (wideHeader()) {
    searchInput.value.focus()
    return
  }
  searchOpen.value = true
  await nextTick()
  mobileSearchInput.value.focus()
}
function closeSearch() {
  searchOpen.value = false
  searchButton.value.focus()
}
function onKey(event) {
  if (event.key !== '/' || event.metaKey || event.ctrlKey || event.altKey) return
  if (asking.value || event.target.closest('input, textarea, select, [contenteditable]')) return
  event.preventDefault()
  focusSearch()
}
onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <div class="min-h-dvh">
    <header
      class="sticky top-0 z-30 flex h-14 items-center gap-1.5 border-b border-zinc-200 bg-white/90 px-3 sm:gap-3 sm:px-4 backdrop-blur dark:border-zinc-800 dark:bg-zinc-900/90"
    >
      <button
        ref="menuButton"
        type="button"
        class="lk-btn -ml-1 px-2 lg:hidden"
        :aria-expanded="menu"
        aria-controls="lookout-nav"
        aria-label="Menu"
        @click="menu = !menu"
      >
        <svg viewBox="0 0 20 20" class="size-4" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
          <path v-if="!menu" d="M3 5h14M3 10h14M3 15h14" />
          <path v-else d="M5 5l10 10M15 5L5 15" />
        </svg>
      </button>
      <RouterLink :to="{ name: 'dashboard' }" class="flex items-center gap-2 font-semibold tracking-tight">
        <svg viewBox="0 0 24 24" class="size-6 text-indigo-600 dark:text-indigo-400" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
          <circle cx="12" cy="12" r="9" />
          <circle cx="12" cy="12" r="3.5" fill="currentColor" stroke="none" />
          <path d="M12 1.5v4M12 18.5v4M1.5 12h4M18.5 12h4" />
        </svg>
        Lookout
      </RouterLink>
      <span
        v-if="environment"
        class="hidden rounded-full border border-zinc-200 px-2 py-0.5 text-xs text-zinc-500 sm:inline dark:border-zinc-700 dark:text-zinc-400"
      >{{ environment }}</span>
      <span class="flex-1" />
      <form role="search" class="relative hidden w-full max-w-xs sm:block" @submit.prevent="submitSearch">
        <svg viewBox="0 0 20 20" class="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-zinc-500 dark:text-zinc-400" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
          <circle cx="9" cy="9" r="5.5" /><path d="M13 13l4 4" />
        </svg>
        <input
          ref="searchInput"
          v-model="search"
          type="search"
          class="lk-input pr-7 pl-8"
          placeholder="Search"
          aria-label="Search Lookout"
          aria-keyshortcuts="/"
          @keydown.esc="$event.target.blur()"
        />
        <kbd class="pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 rounded border border-zinc-300 px-1 text-xs text-zinc-500 dark:text-zinc-400 dark:border-zinc-700">/</kbd>
      </form>
      <button
        type="button"
        class="lk-btn px-2 sm:hidden"
        :aria-expanded="searchOpen"
        ref="searchButton"
        aria-controls="lookout-mobile-search"
        aria-label="Search"
        @click="searchOpen ? (searchOpen = false) : focusSearch()"
      >
        <svg viewBox="0 0 20 20" class="size-4" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
          <circle cx="9" cy="9" r="5.5" /><path d="M13 13l4 4" />
        </svg>
      </button>
      <button
        type="button"
        class="lk-btn px-2 sm:px-3"
        :aria-pressed="live"
        :title="live ? (stream.connected.value ? 'Live: new requests and jobs appear as they are stored' : 'Live: refreshing every few seconds') : 'Show new requests and jobs as they arrive'"
        @click="live = !live"
      >
        <span class="size-2 rounded-full" :class="live ? 'bg-emerald-500 motion-safe:animate-pulse' : 'bg-zinc-400 dark:bg-zinc-600'" />
        Live
      </button>
      <button
        type="button"
        class="lk-btn px-2 text-rose-700 sm:px-3 hover:bg-rose-50 dark:text-rose-400 dark:hover:bg-rose-500/10"
        title="Delete everything Lookout has recorded"
        @click="askToClear"
      >Clear</button>
    </header>
    <div
      class="sticky top-14 z-30 flex h-11 items-center gap-2 border-b border-zinc-200 bg-white/90 px-4 backdrop-blur dark:border-zinc-800 dark:bg-zinc-900/90"
    >
      <div class="inline-flex overflow-hidden rounded-md border border-zinc-300 dark:border-zinc-700" role="group" aria-label="Time range">
        <button
          v-for="item in RANGES"
          :key="item.key"
          type="button"
          class="px-2.5 py-1 text-sm font-medium transition not-first:border-l not-first:border-zinc-300 dark:not-first:border-zinc-700"
          :class="item.key === range.key
            ? 'bg-indigo-50 text-indigo-700 dark:bg-indigo-500/15 dark:text-indigo-300'
            : 'bg-white text-zinc-600 hover:bg-zinc-50 dark:bg-zinc-900 dark:text-zinc-300 dark:hover:bg-zinc-800'"
          :aria-label="`${item.key}: ${item.name}`"
          :aria-pressed="item.key === range.key"
          @click="setRange(item.key)"
        >{{ item.key }}</button>
      </div>
      <RangePicker
        :active="range.key === 'custom'"
        :from="String(route.query.from ?? '')"
        :to="String(route.query.to ?? '')"
        @apply="applyCustom"
        @clear="setRange('24h')"
      />
      <span v-if="range.key === 'custom'" class="truncate text-xs text-zinc-500 dark:text-zinc-400">{{ range.label }}</span>
    </div>
    <form
      v-if="searchOpen"
      id="lookout-mobile-search"
      role="search"
      class="sticky top-[6.25rem] z-30 flex gap-2 border-b border-zinc-200 bg-white px-4 py-2 sm:hidden dark:border-zinc-800 dark:bg-zinc-900"
      @submit.prevent="submitSearch"
    >
      <input
        ref="mobileSearchInput"
        v-model="search"
        type="search"
        class="lk-input min-w-0 flex-1"
        placeholder="Search Lookout…"
        aria-label="Search Lookout"
        @keydown.esc="closeSearch"
      />
      <button type="submit" class="lk-btn">Go</button>
    </form>

    <div class="lg:grid lg:grid-cols-[14rem_minmax(0,1fr)]">
      <div v-if="menu" class="fixed inset-0 top-[6.25rem] z-10 bg-zinc-950/30 lg:hidden" aria-hidden="true" @click="menu = false" />
      <nav
        id="lookout-nav"
        aria-label="Lookout"
        class="fixed inset-y-0 top-[6.25rem] left-0 z-20 w-64 overflow-y-auto border-r border-zinc-200 bg-white px-3 py-4 transition-transform lg:sticky lg:z-0 lg:h-[calc(100dvh-6.25rem)] lg:visible lg:w-auto lg:translate-x-0 dark:border-zinc-800 dark:bg-zinc-900"
        :class="menu ? 'translate-x-0' : 'invisible -translate-x-full'"
        @keydown.esc="closeMenu"
      >
        <div v-for="(section, s) in sections" :key="s" class="mb-4">
          <h2 v-if="section.title" class="mb-1 px-2 text-xs font-semibold tracking-wider text-zinc-500 uppercase dark:text-zinc-400">
            {{ section.title }}
          </h2>
          <RouterLink
            v-for="item in section.items"
            :key="item.label"
            :to="item.to"
            class="block rounded-md px-2 py-1.5 text-sm transition"
            :class="item.match(route)
              ? 'bg-indigo-50 font-semibold text-indigo-700 dark:bg-indigo-500/10 dark:text-indigo-300'
              : 'text-zinc-700 hover:bg-zinc-100 dark:text-zinc-300 dark:hover:bg-zinc-800'"
            :aria-current="item.match(route) ? 'page' : undefined"
          >{{ item.label }}</RouterLink>
        </div>
      </nav>

      <main class="min-w-0 px-4 py-6 sm:px-6 lg:px-8">
        <p
          role="status"
          class="text-sm"
          :class="[notice ? 'mb-4' : '', notice && notice.tone === 'bad' ? 'text-rose-700 dark:text-rose-400' : 'text-emerald-700 dark:text-emerald-400']"
        >{{ notice ? notice.text : '' }}</p>
        <RouterView :key="pageKey" />
        <p class="mt-8 text-xs text-zinc-500 dark:text-zinc-400">
          Lookout<template v-if="config.store"> · store: {{ config.store }}</template>
        </p>
      </main>
    </div>

    <ConfirmDialog
      v-if="asking"
      title="Delete everything Lookout has recorded?"
      action="Delete everything"
      busy-action="Deleting…"
      :busy="clearing"
      @confirm="clear"
      @cancel="asking = false"
    >
      Every request, job, exception and case goes, with the measurements behind the charts. This cannot be undone.
    </ConfirmDialog>
  </div>
</template>
