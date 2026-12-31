<script setup>
// Two dates from a calendar: the header's custom window. A click or Enter
// picks a day; the arrow keys walk the days, Page Up and Page Down the months.
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'

import { formatDay, parseDay } from '../range.js'

const props = defineProps({
  active: Boolean,
  from: { type: String, default: '' },
  to: { type: String, default: '' },
})
const emit = defineEmits(['apply', 'clear'])

const MAX_DAYS = 60
const WEEKDAYS = ['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa']

const open = ref(false)
const root = ref(null)
const button = ref(null)
// The day the arrow keys are on, whose month is the one shown.
const cursor = ref(today())
const start = ref(null)
const end = ref(null)
const error = ref('')

function today() {
  const now = new Date()
  return new Date(now.getFullYear(), now.getMonth(), now.getDate())
}
const inDays = (date, n) => new Date(date.getFullYear(), date.getMonth(), date.getDate() + n)
/** The same day `n` months on, or that month's last day when it is shorter. */
function inMonths(date, n) {
  const length = new Date(date.getFullYear(), date.getMonth() + n + 1, 0).getDate()
  return new Date(date.getFullYear(), date.getMonth() + n, Math.min(date.getDate(), length))
}
const future = (day) => day > today()
const same = (a, b) => a?.getTime() === b?.getTime()

const monthLabel = computed(() => cursor.value.toLocaleDateString(undefined, { month: 'long', year: 'numeric' }))
const lastMonth = computed(() => future(new Date(cursor.value.getFullYear(), cursor.value.getMonth() + 1, 1)))
const days = computed(() => {
  const year = cursor.value.getFullYear()
  const month = cursor.value.getMonth()
  const count = new Date(year, month + 1, 0).getDate()
  return Array.from({ length: count }, (_, i) => new Date(year, month, i + 1))
})

function pick(day) {
  error.value = ''
  cursor.value = day
  if (!start.value || end.value) {
    start.value = day
    end.value = null
    return
  }
  end.value = day
  if (day < start.value) [start.value, end.value] = [day, start.value]
  // Both ends count, and a day is not always 24 hours long.
  const length = Math.round((end.value - start.value) / 86_400_000) + 1
  if (length > MAX_DAYS) error.value = `That is ${length} days. Choose ${MAX_DAYS} or fewer.`
}

function dayClass(day) {
  if (same(day, start.value) || same(day, end.value)) return 'bg-indigo-600 text-white'
  if (end.value && day > start.value && day < end.value) return 'bg-indigo-50 text-indigo-800 dark:bg-indigo-500/15 dark:text-indigo-200'
  if (future(day)) return 'cursor-not-allowed text-zinc-300 dark:text-zinc-600'
  if (same(day, today())) return 'text-indigo-700 ring-1 ring-indigo-400 ring-inset dark:text-indigo-300'
  return 'text-zinc-800 hover:bg-zinc-100 dark:text-zinc-100 dark:hover:bg-zinc-800'
}

async function goTo(day) {
  cursor.value = future(day) ? today() : day
  await nextTick()
  root.value.querySelector('[data-day][tabindex="0"]').focus()
}
function onDayKey(event) {
  const day = cursor.value
  const to = {
    ArrowLeft: () => inDays(day, -1),
    ArrowRight: () => inDays(day, 1),
    ArrowUp: () => inDays(day, -7),
    ArrowDown: () => inDays(day, 7),
    Home: () => inDays(day, -day.getDay()),
    End: () => inDays(day, 6 - day.getDay()),
    PageUp: () => inMonths(day, -1),
    PageDown: () => inMonths(day, 1),
  }[event.key]
  if (!to) return
  event.preventDefault()
  goTo(to())
}
function turn(months) {
  const day = inMonths(cursor.value, months)
  cursor.value = future(day) ? today() : day
}

function show() {
  const from = parseDay(props.from)
  const to = parseDay(props.to)
  start.value = from
  end.value = to && to >= from ? to : null
  error.value = ''
  open.value = true
  goTo(from || today())
}
function close() {
  open.value = false
  button.value.focus()
}
function apply() {
  if (!start.value || !end.value) error.value = 'Choose a start date and an end date first.'
  if (error.value) return
  emit('apply', { from: formatDay(start.value), to: formatDay(end.value) })
  close()
}
// What was picked, or the window in use, whichever there is.
function clear() {
  start.value = null
  end.value = null
  error.value = ''
  if (!props.active) return
  emit('clear')
  close()
}

function onOutside(event) {
  if (open.value && !root.value.contains(event.target)) open.value = false
}
onMounted(() => document.addEventListener('mousedown', onOutside))
onBeforeUnmount(() => document.removeEventListener('mousedown', onOutside))

const spoken = (day) => day.toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' })
const short = (day) => day.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' })
const summary = computed(() => {
  if (!start.value) return 'Choose a start date, then an end date.'
  if (!end.value) return `From ${short(start.value)}. Now choose the end date.`
  return `${short(start.value)} to ${short(end.value)}`
})
</script>

<template>
  <div ref="root" class="sm:relative" @keydown.esc="open && close()">
    <button
      ref="button"
      type="button"
      class="lk-btn px-2"
      :class="active ? 'border-indigo-500 bg-indigo-50 text-indigo-700 dark:border-indigo-400 dark:bg-indigo-500/15 dark:text-indigo-300' : ''"
      :aria-expanded="open"
      aria-haspopup="dialog"
      aria-label="Custom date range"
      title="Custom date range"
      @click="open ? close() : show()"
    >
      <svg viewBox="0 0 20 20" class="size-4" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true">
        <rect x="3" y="4" width="14" height="13" rx="1.5" />
        <path d="M3 8h14M7 2.5v3M13 2.5v3" />
      </svg>
    </button>
    <!-- On a phone it spans the bar it opens from: hung from the button it
         would run off the left of the screen. -->
    <div
      v-if="open"
      role="dialog"
      aria-label="Custom date range"
      class="absolute inset-x-4 top-full z-40 mt-2 max-w-72 rounded-lg border border-zinc-200 bg-white p-3 shadow-lg sm:right-auto sm:left-0 sm:w-72 dark:border-zinc-700 dark:bg-zinc-900"
    >
      <div class="mb-2 flex items-center justify-between">
        <button type="button" class="lk-btn px-2" aria-label="Previous month" @click="turn(-1)">
          <svg viewBox="0 0 20 20" class="size-3.5" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 4l-6 6 6 6" /></svg>
        </button>
        <span class="text-sm font-semibold" aria-live="polite">{{ monthLabel }}</span>
        <button
          type="button"
          class="lk-btn px-2 aria-disabled:opacity-50"
          aria-label="Next month"
          :aria-disabled="lastMonth"
          @click="lastMonth || turn(1)"
        >
          <svg viewBox="0 0 20 20" class="size-3.5" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M8 4l6 6-6 6" /></svg>
        </button>
      </div>
      <div class="grid grid-cols-7 gap-1 text-center text-xs font-semibold tracking-wide text-zinc-500 uppercase dark:text-zinc-400" aria-hidden="true">
        <span v-for="name in WEEKDAYS" :key="name">{{ name }}</span>
      </div>
      <div class="mt-1 grid grid-cols-7 gap-1" role="group" :aria-label="monthLabel" @keydown="onDayKey">
        <button
          v-for="(day, i) in days"
          :key="day.getTime()"
          type="button"
          data-day
          class="flex aspect-square items-center justify-center rounded-md text-sm tabular-nums transition focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-indigo-500"
          :class="dayClass(day)"
          :style="i === 0 ? { gridColumnStart: day.getDay() + 1 } : null"
          :disabled="future(day)"
          :tabindex="same(day, cursor) ? 0 : -1"
          :aria-pressed="same(day, start) || same(day, end)"
          :aria-label="spoken(day)"
          @click="pick(day)"
        >{{ day.getDate() }}</button>
      </div>
      <p class="mt-2 text-xs text-zinc-500 dark:text-zinc-400" role="status">{{ summary }}</p>
      <p class="mt-1 text-xs text-rose-700 empty:hidden dark:text-rose-400" role="alert">{{ error }}</p>
      <div class="mt-3 flex gap-2">
        <button type="button" class="lk-btn" @click="apply">Apply</button>
        <button type="button" class="lk-btn" @click="clear">Clear</button>
      </div>
    </div>
  </div>
</template>
