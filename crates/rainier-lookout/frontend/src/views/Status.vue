<script setup>
import { computed, ref } from 'vue'

import Empty from '../components/Empty.vue'
import ErrorBox from '../components/ErrorBox.vue'
import Pill from '../components/Pill.vue'
import { api } from '../api.js'
import { percent, plural, TYPES } from '../format.js'
import { usePolling } from '../live.js'
import { useLoad } from '../load.js'

const status = ref(null)
const { error, load: loadAnswer } = useLoad()
const load = () => loadAnswer(api.status, ({ data }) => (status.value = data))
load()
usePolling(load, 15_000, { on: 'both' })

const share = (rate) => percent(rate * 100)
const settings = computed(() => {
  const s = status.value
  return [
    ['Recording', s.enabled ? 'on' : 'off'],
    ['Environment', s.environment || '—'],
    ['Store', `${s.store} (${s.store_kind})`],
    ['Requests sampled', share(s.sample_rates.request)],
    ['Jobs sampled', share(s.sample_rates.job)],
    ['Commands sampled', share(s.sample_rates.command)],
    ['Requests and jobs kept', plural(s.retention.batches_hours, 'hour')],
    ['Measurements kept', plural(s.retention.aggregates_days, 'day')],
    ['Lowest log level', s.log_level],
    [
      'N+1 detection',
      s.n_plus_one.enabled ? `${s.n_plus_one.min_repeats} or more repeats, taking ${s.n_plus_one.min_total_ms} ms or more` : 'off',
    ],
  ]
})

const watchers = computed(() => Object.entries(status.value.watchers))
</script>

<template>
  <div class="space-y-5">
    <div>
      <h1 class="text-xl font-semibold tracking-tight">Status</h1>
      <p class="mt-1 text-sm text-zinc-500 dark:text-zinc-400">What Lookout records, how much of it, and for how long.</p>
    </div>
    <ErrorBox :error="error" what="Could not load the status." :retry="load" />
    <Empty v-if="!status && !error">Loading…</Empty>
    <template v-if="status">
      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">Settings</h2></header>
        <dl class="divide-y divide-zinc-100 dark:divide-zinc-800">
          <div v-for="[name, value] in settings" :key="name" class="flex flex-wrap justify-between gap-2 px-4 py-2.5 text-sm">
            <dt class="text-zinc-500 dark:text-zinc-400">{{ name }}</dt>
            <dd class="font-medium">{{ value }}</dd>
          </div>
        </dl>
      </section>
      <section class="lk-card">
        <header class="lk-card-header"><h2 class="text-sm font-semibold">Watchers</h2></header>
        <ul class="grid divide-y divide-zinc-100 sm:grid-cols-2 sm:divide-y-0 lg:grid-cols-3 dark:divide-zinc-800">
          <li
            v-for="[type, w] in watchers"
            :key="type"
            class="flex items-center gap-2 px-4 py-2.5 text-sm sm:border-b sm:border-zinc-100 dark:sm:border-zinc-800"
          >
            <span class="flex-1">{{ TYPES[type] }}</span>
            <span v-if="w.slow_ms" class="text-xs text-zinc-500 dark:text-zinc-400">slow from {{ w.slow_ms }} ms</span>
            <span v-if="w.enabled && w.sample_rate < 1" class="text-xs text-zinc-500 dark:text-zinc-400">{{ share(w.sample_rate) }} sampled</span>
            <Pill :tone="w.enabled ? 'ok' : 'neutral'">{{ w.enabled ? 'on' : 'off' }}</Pill>
          </li>
        </ul>
      </section>
    </template>
  </div>
</template>
