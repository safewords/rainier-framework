<script setup>
import { computed, nextTick, ref } from 'vue'
import { useRoute } from 'vue-router'

import BatchStatus from '../components/BatchStatus.vue'
import BrowserView from '../components/BrowserView.vue'
import ClientCard from '../components/ClientCard.vue'
import PageView from '../components/PageView.vue'
import ReplayPlayer from '../components/ReplayPlayer.vue'
import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Flags from '../components/Flags.vue'
import Json from '../components/Json.vue'
import Pill from '../components/Pill.vue'
import StackTrace from '../components/StackTrace.vue'
import TimeAgo from '../components/TimeAgo.vue'
import UserCard from '../components/UserCard.vue'
import Waterfall from '../components/Waterfall.vue'
import { api } from '../api.js'
import { exceptionOf } from '../entries.js'
import { absolute, caseId, duration, familyKey, issueRoute, itemRoute, KIND_NAME, kindAt, KINDS } from '../format.js'
import { useLoad } from '../load.js'
import { usePageTitle } from '../title.js'

const props = defineProps({ id: { type: String, required: true } })
const route = useRoute()

const batch = ref(null)
const { error, load: loadAnswer } = useLoad()
const load = () =>
  loadAnswer(
    async () => (await api.batch(props.id)).data,
    (found) => {
      batch.value = found
      if (found.trace_id) loadRelated()
    },
  )
load()

// What else is on its trace. Null until it has answered: only then can the
// page say that something was not kept.
const related = ref(null)
const { error: relatedError, load: loadPage } = useLoad()
const loadRelated = () =>
  loadPage(
    () => api.batches({ trace: batch.value.trace_id, limit: 50 }),
    (page) => (related.value = page.data.filter((b) => b.id !== props.id)),
  )
const others = computed(() => related.value ?? [])

const kind = computed(() => batch.value?.kind ?? kindAt(route.params.kind) ?? 'request')
const list = computed(() => KINDS.find((k) => k.key === kind.value).label)
const heading = computed(() => {
  if (batch.value) return batch.value.summary
  if (!error.value) return 'Loading…'
  return error.value.status === 404 ? 'Not found' : 'Could not load this'
})
usePageTitle(() => batch.value && [batch.value.summary, list.value])

// How the browser saw it (LOOKOUT_RUM): reports on the same trace. On a
// browser batch, the request it describes, for the server's side of it.
const isReplay = (b) => b.tags.includes('replay')
const fromBrowser = computed(() => batch.value.kind === 'browser')
const isCall = computed(() => fromBrowser.value && !isReplay(batch.value))
const browserReports = computed(() => (fromBrowser.value ? [] : others.value.filter((b) => b.kind === 'browser' && !isReplay(b))))
// Session replays on the same trace (LOOKOUT_RUM_REPLAY): what the page
// looked like before this request failed or was slow.
const replays = computed(() => (fromBrowser.value && !isCall.value ? [] : others.value.filter((b) => b.kind === 'browser' && isReplay(b))))
const serverSide = computed(() => others.value.find((b) => b.kind === 'request'))
// The page view an API call report came from, by its `pageview:` tag.
const pageViewTag = computed(() => batch.value.tags.find((t) => t.startsWith('pageview:')))

// The request's own record: who made it and what with, what it carried and
// what it answered, when Lookout was asked to keep them (LOOKOUT_CAPTURE_USER,
// _CLIENT, _REQUEST_HEADERS, _REQUEST_BODY, _RESPONSE_BODY). Redacted on the
// server already.
const root = computed(() => batch.value.entries.find((e) => e.type === 'request')?.content ?? {})
const payload = computed(() =>
  [
    ['Request headers', root.value['request.headers']],
    ['Request body', root.value['request.body']],
    ['Response body', root.value['response.body']],
  ].filter(([, value]) => value !== undefined && value !== null),
)

const facts = computed(() => {
  const b = batch.value
  return [
    ['Kind', KIND_NAME[b.kind]],
    ['Method', b.method],
    ['Route', b.route_name],
    ['Pattern', b.route_pattern, true],
    ['Status', b.status],
    ['Duration', duration(b.duration_us)],
    ['Started', absolute(b.started_at)],
    ['Guard', b.guard],
    ['User', b.user_id],
    ['Host', b.host],
    ['Id', b.id, true],
    ['Trace', b.trace_id, true],
  ]
})

const counts = computed(() => Object.entries(Object.groupBy(batch.value.entries, (e) => e.type)).map(([type, { length }]) => [type, length]))

// --- One entry of the timeline, opened below it. The timeline can be longer
// than the screen, so opening one goes to it, and closing it goes back.
const selected = ref(null)
const detail = ref(null)
const entry = computed(() => batch.value.entries.find((e) => e.id === selected.value))
const failure = computed(() => {
  if (entry.value.type !== 'exception') return null
  const familyName = familyKey(entry.value)
  return { ...exceptionOf(entry.value), key: familyName, caseId: caseId(familyName) }
})
const offset = (e) => Math.max(0, (Date.parse(e.occurred_at) - Date.parse(batch.value.started_at)) * 1000)

async function select(id) {
  selected.value = selected.value === id ? null : id
  await nextTick()
  detail.value?.focus()
}
function close() {
  document.querySelector(`[data-entry="${selected.value}"]`).focus()
  selected.value = null
}
</script>

<template>
  <div class="space-y-5">
    <RouterLink
      :to="{ name: 'batches', query: { kind } }"
      class="text-sm text-zinc-500 hover:text-indigo-600 dark:text-zinc-400 dark:hover:text-indigo-400"
    >← {{ list }}</RouterLink>

    <div>
      <p class="lk-th">{{ KIND_NAME[kind] }}</p>
      <h1 class="mt-1 text-lg font-semibold break-all sm:text-xl" :class="batch ? 'font-mono' : ''">{{ heading }}</h1>
      <div v-if="batch" class="mt-2 flex flex-wrap items-center gap-2 text-sm text-zinc-500 dark:text-zinc-400">
        <BatchStatus :batch="batch" />
        <span class="tabular-nums">{{ duration(batch.duration_us) }}</span>
        <span>·</span>
        <TimeAgo :at="batch.started_at" />
        <Flags :exception="batch.has_exception" :slow="batch.has_slow" :tags="batch.tags" />
      </div>
    </div>

    <p v-if="error?.status === 404" class="text-sm text-zinc-500 dark:text-zinc-400">It may have been pruned, or never kept.</p>
    <ErrorBox v-else :error="error" :retry="load" />

    <template v-if="batch">

      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">Details</h2></header>
        <dl class="grid grid-cols-2 gap-x-6 gap-y-4 p-4 sm:grid-cols-3 lg:grid-cols-4">
          <div v-for="[name, value, mono] in facts" :key="name" class="min-w-0">
            <dt class="lk-th">{{ name }}</dt>
            <dd class="mt-0.5 text-sm break-words" :class="mono ? 'font-mono text-[12.5px]' : ''">
              {{ value ?? '—' }}
            </dd>
          </div>
          <div class="col-span-2 min-w-0 sm:col-span-3 lg:col-span-4">
            <dt class="lk-th">Tags</dt>
            <dd class="mt-1 flex flex-wrap gap-1">
              <Pill v-for="tag in batch.tags" :key="tag">{{ tag }}</Pill>
              <span v-if="!batch.tags.length" class="text-sm">—</span>
            </dd>
          </div>
        </dl>
      </section>

      <UserCard
        v-if="batch.kind === 'request' && (root.user || batch.user_id)"
        :user="root.user"
        :user-id="batch.user_id"
        :guard="batch.guard"
      />
      <ClientCard v-if="root.client" :client="root.client" />
      <PageView v-if="batch.kind === 'page'" :batch="batch" />
      <!-- An API call from the browser, and the request it was on the
           server: kept because it was slow or failed, or paired when the
           browser reported it. Side by side, so the two times compare. -->
      <section v-if="isCall && serverSide" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">The request on the server</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">the same trace</span>
        </header>
        <RouterLink
          :to="itemRoute(serverSide)"
          class="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3 hover:bg-zinc-50 dark:hover:bg-zinc-800/50"
        >
          <span class="min-w-0 flex-1 truncate font-mono text-[13px]">{{ serverSide.summary }}</span>
          <BatchStatus :batch="serverSide" />
          <span class="text-sm tabular-nums">{{ duration(serverSide.duration_us) }} on the server</span>
          <span class="text-sm text-zinc-500 tabular-nums dark:text-zinc-400">of {{ duration(batch.duration_us) }} in the browser</span>
          <span class="text-xs text-indigo-600 dark:text-indigo-400">queries and timeline →</span>
        </RouterLink>
      </section>
      <p v-if="isCall && pageViewTag" class="text-sm text-zinc-500 dark:text-zinc-400">
        Made by a page view:
        <RouterLink
          :to="{ name: 'batches', query: { kind: 'page', tag: pageViewTag } }"
          class="text-indigo-600 underline dark:text-indigo-400"
        >what that page did</RouterLink>.
      </p>
      <template v-if="isCall">
        <p v-if="related && !serverSide" class="text-sm text-zinc-500 dark:text-zinc-400">
          The server's side of this request was not kept. Only slow and failed requests are.
          <template v-if="batch.route_name">
            Its route:
            <RouterLink :to="issueRoute('request', batch.route_name)" class="text-indigo-600 underline dark:text-indigo-400">{{ batch.route_name }}</RouterLink>.
          </template>
        </p>
        <BrowserView :batch="batch" :server-us="serverSide?.duration_us" />
      </template>
      <ReplayPlayer v-else-if="fromBrowser" :batch="batch" />
      <BrowserView v-for="report in browserReports" :id="report.id" :key="report.id" :server-us="batch.duration_us" />
      <ReplayPlayer v-for="r in replays" :id="r.id" :key="r.id" />

      <section v-if="payload.length" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Payload</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">redacted: sensitive fields hidden, secret-looking values starred</span>
        </header>
        <div class="space-y-4 p-4">
          <div v-for="[label, value] in payload" :key="label">
            <h3 class="lk-th mb-1.5">{{ label }}</h3>
            <Json :value="value" :label="label" />
          </div>
        </div>
      </section>

      <ErrorBox :error="relatedError" what="Could not load what else is on its trace." :retry="loadRelated" />
      <section v-if="others.length" class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Related</h2>
          <span class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">the same trace: what this queued, or what queued it</span>
        </header>
        <ul class="divide-y divide-zinc-100 dark:divide-zinc-800">
          <li v-for="other in others" :key="other.id">
            <RouterLink
              :to="itemRoute(other)"
              class="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-2.5 hover:bg-zinc-50 dark:hover:bg-zinc-800/50"
            >
              <Pill tone="accent">{{ KIND_NAME[other.kind] }}</Pill>
              <span class="order-last min-w-0 basis-full truncate font-mono text-[13px] sm:order-none sm:flex-1">{{ other.summary }}</span>
              <BatchStatus :batch="other" />
              <span class="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">{{ duration(other.duration_us) }}</span>
              <span class="text-xs text-zinc-500 dark:text-zinc-400"><TimeAgo :at="other.started_at" /></span>
            </RouterLink>
          </li>
        </ul>
      </section>

      <section class="lk-card">
        <header class="lk-card-header">
          <h2 class="text-sm font-semibold">Timeline</h2>
          <span class="flex flex-wrap gap-1">
            <Pill v-for="[type, n] in counts" :key="type">{{ n }} {{ type }}</Pill>
          </span>
          <span class="ml-auto hidden text-xs text-zinc-500 sm:inline dark:text-zinc-400">open an entry for its content</span>
        </header>
        <Waterfall v-if="batch.entries.length" :batch="batch" :selected="selected" @select="select" />
        <Empty v-else>Nothing was recorded inside it.</Empty>

        <div
          v-if="entry"
          ref="detail"
          tabindex="-1"
          role="region"
          aria-label="The opened entry"
          class="scroll-mt-28 space-y-3 border-t border-zinc-200 p-4 outline-none dark:border-zinc-800"
        >
          <div class="flex flex-wrap items-center gap-2">
            <Pill tone="accent">{{ entry.type }}</Pill>
            <Flags :slow="entry.tags.includes('slow')" :tags="entry.tags" />
            <span class="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">
              +{{ duration(offset(entry)) }} · {{ duration(entry.duration_us) }}
            </span>
            <button type="button" class="lk-btn ml-auto" @click="close">Close</button>
          </div>
          <p class="font-mono text-[13px] break-all">{{ entry.summary }}</p>
          <dl class="grid grid-cols-1 gap-3 text-sm sm:grid-cols-3">
            <div class="min-w-0"><dt class="lk-th">Span</dt><dd class="truncate font-mono text-xs">{{ entry.span_id || '—' }}</dd></div>
            <div class="min-w-0"><dt class="lk-th">Parent</dt><dd class="truncate font-mono text-xs">{{ entry.parent_span_id || '—' }}</dd></div>
            <div class="min-w-0"><dt class="lk-th">Family</dt><dd class="truncate font-mono text-xs" :title="entry.family_hash">{{ entry.family_hash || '—' }}</dd></div>
          </dl>
          <div v-if="entry.tags.length" class="flex flex-wrap gap-1">
            <Pill v-for="tag in entry.tags" :key="tag">{{ tag }}</Pill>
          </div>
          <div v-if="failure" class="space-y-3 rounded-lg border border-rose-200 p-3 dark:border-rose-500/30">
            <div class="flex flex-wrap items-center gap-2">
              <Pill v-if="failure.kind" tone="bad">{{ failure.kind }}</Pill>
              <span class="flex-1" />
              <RouterLink
                :to="issueRoute('exception', failure.key)"
                class="text-sm text-indigo-600 hover:underline dark:text-indigo-400"
              >Every one like it →</RouterLink>
              <RouterLink
                :to="{ name: 'case', params: { id: failure.caseId } }"
                class="text-sm text-indigo-600 hover:underline dark:text-indigo-400"
              >Case →</RouterLink>
            </div>
            <p class="font-mono text-[13px] break-words whitespace-pre-wrap">{{ failure.message }}</p>
            <ol v-if="failure.sources.length" class="space-y-1">
              <li v-for="(s, i) in failure.sources" :key="i" class="font-mono text-xs break-words text-zinc-600 dark:text-zinc-400">↳ {{ s }}</li>
            </ol>
            <div>
              <h3 class="lk-th mb-1.5">Stack</h3>
              <StackTrace :frames="failure.frames" :backtrace="failure.backtrace" />
            </div>
          </div>
          <div v-if="entry.content?.['code.trace']">
            <h3 class="lk-th mb-1.5">Called from</h3>
            <StackTrace :frames="entry.content?.['code.trace']" />
          </div>
          <div v-if="entry.family_hash && entry.type !== 'exception'">
            <RouterLink
              :to="issueRoute(entry.type, entry.family_hash)"
              class="text-sm text-indigo-600 hover:underline dark:text-indigo-400"
            >Every {{ entry.type.replaceAll('_', ' ') }} like this →</RouterLink>
          </div>
          <Json :value="entry.content" label="Everything recorded about it" />
        </div>
      </section>
    </template>
  </div>
</template>
