<script setup>
// Browser sessions (LOOKOUT_RUM): page views grouped by the browser session
// they belong to (one tab, renewed after 30 idle minutes), newest first,
// with what the application said the session is (`describe_session`:
// `profile:ada`). A session's page lays out everything in it as one timeline.
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'

import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Pill from '../components/Pill.vue'
import TimeAgo from '../components/TimeAgo.vue'
import { api } from '../api.js'
import { duration, plural } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad } from '../load.js'

const route = useRoute()
const router = useRouter()
const asked = computed(() => String(route.query.user ?? ''))
const user = ref(asked.value)
let typing = null
watch(user, (value) => {
  clearTimeout(typing)
  typing = setTimeout(() => router.replace({ query: { ...route.query, user: value.trim() || undefined } }), 300)
})
onBeforeUnmount(() => clearTimeout(typing))

const batches = ref([])
const { loading, error, load: loadPages } = useLoad()
const load = () =>
  loadPages(
    () => {
      const params = { limit: 200, user: asked.value }
      return Promise.all([api.batches({ ...params, kind: 'page' }), api.batches({ ...params, kind: 'browser', tag: 'replay' })])
    },
    ([pages, replays]) => (batches.value = pages.data.concat(replays.data)),
  )
watch(
  asked,
  (value) => {
    if (value !== user.value.trim()) user.value = value
    loading.value = true
    batches.value = []
    load()
  },
  { immediate: true },
)
usePolling(load, 15_000)

const sessionOf = (b) => b.tags.find((t) => t.startsWith('session:'))?.slice('session:'.length)

// Lookout's own tag prefixes; any other `name:value` tag is the
// application's label for the session (rum.rs, RESERVED_CONTEXT).
const OWN = new Set(['session', 'user', 'pageview', 'route', 'outcome', 'rum', 'browser', 'page', 'replay', 'held', 'truncated', 'dispatch', 'trace', 'kind'])
const labelsOf = (b) => b.tags.filter((t) => /^[a-z][a-z0-9_-]*:./.test(t) && !OWN.has(t.split(':')[0]))

const sessions = computed(() => {
  const by = new Map()
  for (const b of batches.value) {
    const id = sessionOf(b)
    if (!id) continue
    const s = by.get(id) || { id, users: new Set(), labels: new Set(), pages: 0, errors: 0, replays: 0, first: b.started_at, last: b.started_at, paths: [] }
    if (b.user_id) s.users.add(b.user_id)
    for (const label of labelsOf(b)) s.labels.add(label)
    if (b.kind === 'page') {
      s.pages++
      if (b.has_exception) s.errors++
      const path = b.summary.replace(/^page /, '').split(' — ')[0]
      if (!s.paths.includes(path)) s.paths.push(path)
    } else {
      s.replays++
    }
    if (b.started_at < s.first) s.first = b.started_at
    if (b.started_at > s.last) s.last = b.started_at
    by.set(id, s)
  }
  return [...by.values()].sort((a, b) => b.last.localeCompare(a.last))
})
const span = (s) => duration(Math.max(0, Date.parse(s.last) - Date.parse(s.first)) * 1000)
</script>

<template>
  <div class="space-y-5">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Sessions</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">
        Visitors' page views, grouped by session, newest first. Open one to follow it as a timeline.
      </p>
    </div>
    <div class="flex flex-wrap items-center gap-2">
      <input v-model="user" class="lk-input lg:w-48" type="search" placeholder="User id" aria-label="User id" />
    </div>
    <ErrorBox :error="error" what="Could not load the sessions." :retry="load" />
    <section v-if="!sessions.length && !error" class="lk-card">
      <Empty v-if="loading">Loading…</Empty>
      <Empty v-else-if="asked">No sessions of user {{ asked }}.</Empty>
      <Empty v-else>No sessions yet. They need real user monitoring on (LOOKOUT_RUM) and the page script loaded.</Empty>
    </section>
    <section v-if="sessions.length" class="lk-card">
      <ul class="divide-y divide-zinc-100 dark:divide-zinc-800">
        <li v-for="s in sessions" :key="s.id">
          <RouterLink
            :to="{ name: 'session', params: { id: s.id } }"
            class="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 hover:bg-zinc-50 dark:hover:bg-zinc-800/50"
          >
            <span class="font-mono text-[12.5px] text-zinc-500 dark:text-zinc-400">{{ s.id.slice(0, 10) }}</span>
            <span v-if="s.users.size" class="text-sm font-medium">user {{ [...s.users].join(', ') }}</span>
            <span v-else class="text-sm text-zinc-500 dark:text-zinc-400">anonymous</span>
            <Pill v-for="label in [...s.labels].slice(0, 3)" :key="label">{{ label }}</Pill>
            <span class="min-w-0 flex-1 truncate font-mono text-[12.5px]">{{ s.paths.slice(0, 4).join(' → ') }}</span>
            <Pill>{{ plural(s.pages, 'page view') }}</Pill>
            <Pill v-if="s.errors" tone="bad">{{ s.errors }} with errors</Pill>
            <Pill v-if="s.replays" tone="accent">replay</Pill>
            <span class="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">{{ span(s) }}</span>
            <span class="text-xs text-zinc-500 dark:text-zinc-400"><TimeAgo :at="s.last" /></span>
          </RouterLink>
        </li>
      </ul>
    </section>
  </div>
</template>
