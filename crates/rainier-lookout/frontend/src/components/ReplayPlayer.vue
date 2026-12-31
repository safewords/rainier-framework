<script setup>
// A session replay (LOOKOUT_RUM_REPLAY): the seconds of the page before a
// request failed, was slow, or the page threw — as recorded, masked: text is
// asterisks, inputs empty, media blank boxes. Unpacked here, in the viewer's
// browser; the server never opens it.
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Replayer } from '@rrweb/replay'
import '@rrweb/replay/dist/style.css'

import { api } from '../api.js'
import { duration } from '../format.js'
import { stitch, unpack } from '../replay.js'

const props = defineProps({
  // The replay's batch: its id, or the batch itself when already loaded.
  id: { type: String, default: null },
  batch: { type: Object, default: null },
  // Several pieces of one page view or session, played as one, in order.
  ids: { type: Array, default: null },
  title: { type: String, default: 'Replay' },
})

const stage = ref(null)
const frame = ref(null)
const state = ref('loading') // loading | ready | unreachable | unplayable | empty
const MESSAGE = {
  loading: 'Loading…',
  empty: 'Nothing was recorded.',
  unreachable: 'Could not load this replay.',
  unplayable: 'This replay could not be played.',
}
const playing = ref(false)
const at = ref(0)
const total = ref(0)
const scale = ref(1)
const size = ref({ width: 0, height: 0 })
const content = ref({})
let replayer = null
let ticker = null

const TRIGGER = {
  failed: 'a request failed',
  slow: 'a request was slow',
  error: 'the page threw an error',
  recording: 'the visitor is recorded throughout',
}
const trigger = computed(() => TRIGGER[content.value.trigger] || 'something went wrong')
const page = computed(() => content.value.page?.url)

function fit() {
  if (state.value !== 'ready') return
  scale.value = Math.min(1, frame.value.clientWidth / size.value.width)
}

// Which load is the latest: one that finishes after the page moved on must not
// put its player on it.
let latest = 0

/** What came through of several. One piece pruned or damaged leaves the rest. */
async function some(promises) {
  const settled = await Promise.allSettled(promises)
  const good = settled.filter((r) => r.status === 'fulfilled').map((r) => r.value)
  if (settled.length && !good.length) throw settled[0].reason
  return good
}
const fetchBatches = () => (props.batch ? [props.batch] : some((props.ids || [props.id]).map(async (id) => (await api.batch(id)).data)))

async function load({ from = 0, play = false } = {}) {
  stop()
  const mine = ++latest
  state.value = 'loading'
  let next = 'unreachable'
  try {
    const batches = await fetchBatches()
    next = 'unplayable'
    const pieces = batches.map((b) => b.entries.find((e) => e.content?.kind === 'replay')).filter(Boolean)
    const events = stitch(await some(pieces.map((p) => unpack(p.content.replay))))
    if (mine !== latest) return
    if (events.length < 2) next = 'empty'
    else {
      content.value = pieces.at(-1).content
      start(events)
      next = 'ready'
    }
  } catch {
    // `next` says how far it got.
  }
  if (mine !== latest) return
  state.value = next
  fit()
  if (next !== 'ready') return
  if (from) seek(from)
  if (play) toggle()
}

function start(events) {
  const meta = events.find((e) => e.type === 4)
  size.value = { width: meta?.data.width || 1280, height: meta?.data.height || 800 }
  replayer = new Replayer(events, {
    root: stage.value,
    skipInactive: true,
    mouseTail: false,
    showWarning: false,
    // Nothing recorded runs: rrweb never replays scripts, and the frame
    // it draws into is sandboxed.
    UNSAFE_replayCanvas: false,
  })
  replayer.iframe.title = 'The recorded page'
  // The recording is to be watched: nothing in it answers a key or a click.
  replayer.iframe.tabIndex = -1
  total.value = replayer.getMetaData().totalTime
  replayer.on('finish', () => {
    playing.value = false
    at.value = total.value
  })
}

function stop() {
  replayer?.destroy()
  replayer = null
  playing.value = false
  at.value = 0
}

function toggle() {
  if (playing.value) replayer.pause()
  else replayer.play(at.value >= total.value ? 0 : at.value)
  playing.value = !playing.value
}

function seek(to) {
  at.value = Math.max(0, Math.min(total.value, to))
  if (playing.value) replayer.play(at.value)
  else replayer.pause(at.value)
}
function click(event) {
  const box = event.currentTarget.getBoundingClientRect()
  seek(((event.clientX - box.left) / box.width) * total.value)
}
const STEP = 1000
function key(event) {
  const to = {
    ArrowRight: at.value + STEP,
    ArrowUp: at.value + STEP,
    ArrowLeft: at.value - STEP,
    ArrowDown: at.value - STEP,
    PageUp: at.value + 10 * STEP,
    PageDown: at.value - 10 * STEP,
    Home: 0,
    End: total.value,
  }[event.key]
  if (to === undefined) return
  event.preventDefault()
  seek(to)
}
const position = computed(() => `${duration(Math.round(at.value * 1000))} / ${duration(Math.round(total.value * 1000))}`)

onMounted(() => {
  load()
  window.addEventListener('resize', fit)
  ticker = setInterval(() => {
    if (playing.value) at.value = Math.min(total.value, replayer.getCurrentTime())
  }, 100)
})
onBeforeUnmount(() => {
  latest += 1
  window.removeEventListener('resize', fit)
  clearInterval(ticker)
  stop()
})
watch(() => [props.id, props.batch], () => load())
// A session still going on: its next piece joins the end, and what was playing
// carries on.
watch(() => props.ids?.join(), () => load({ from: at.value, play: playing.value }))
</script>

<template>
  <section class="lk-card">
    <header class="lk-card-header">
      <h2 class="text-sm font-semibold">{{ title }}</h2>
      <span v-if="state === 'ready'" class="ml-auto text-xs text-zinc-500 dark:text-zinc-400">
        recorded because {{ trigger }}. Text, inputs and media are masked, and the time between recordings is skipped.
      </span>
    </header>
    <div class="space-y-3 p-4">
      <p v-if="page" class="font-mono text-xs break-all text-zinc-500 dark:text-zinc-400">{{ page }}</p>
      <div
        ref="frame"
        class="relative w-full overflow-hidden rounded-lg border border-zinc-200 bg-white dark:border-zinc-800"
        :style="{ height: `${Math.round(size.height * scale) || 240}px` }"
      >
        <div
          ref="stage"
          class="lk-replay origin-top-left"
          :style="{ width: `${size.width}px`, height: `${size.height}px`, transform: `scale(${scale})` }"
        />
        <div v-if="state !== 'ready'" class="absolute inset-0 flex flex-col items-center justify-center gap-3 text-sm text-zinc-600" role="status">
          <p>{{ MESSAGE[state] }}</p>
          <button v-if="state === 'unreachable'" type="button" class="lk-btn" @click="load()">Try again</button>
        </div>
      </div>
      <div v-if="state === 'ready'" class="flex items-center gap-3">
        <button type="button" class="lk-btn" @click="toggle">{{ playing ? 'Pause' : 'Play' }}</button>
        <div
          role="slider"
          tabindex="0"
          aria-label="Position in the replay"
          aria-valuemin="0"
          :aria-valuemax="Math.round(total)"
          :aria-valuenow="Math.round(at)"
          :aria-valuetext="position"
          class="flex h-6 flex-1 cursor-pointer items-center rounded-full outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          @click="click"
          @keydown="key"
        >
          <div class="h-2 flex-1 overflow-hidden rounded-full bg-zinc-200 dark:bg-zinc-800">
            <div class="h-full rounded-full bg-indigo-500" :style="{ width: `${total ? (at / total) * 100 : 0}%` }" />
          </div>
        </div>
        <span class="text-xs text-zinc-500 tabular-nums dark:text-zinc-400">{{ position }}</span>
      </div>
    </div>
  </section>
</template>
