import { onBeforeUnmount, ref } from 'vue'

/**
 * Loading something whose question can change while its answer is on the way.
 * Only the answer to the last question is used: a slow one for the page or the
 * filter before is dropped, and so is one that arrives after the page is gone.
 *
 * `load(ask, use)` answers whether it was still the last when it finished.
 * With `quiet`, a failure changes nothing: a refresh that did not come leaves
 * what is on the page. `failed(error)` hears of it either way.
 */
export function useLoad() {
  const loading = ref(true)
  const error = ref(null)
  let latest = 0
  onBeforeUnmount(() => (latest += 1))

  async function load(ask, use, { quiet = false, failed = () => {} } = {}) {
    const mine = ++latest
    let failure = null
    let answer
    try {
      answer = await ask()
    } catch (e) {
      failure = e
    }
    if (mine !== latest) return false
    if (failure) {
      if (!quiet) error.value = failure
      failed(failure)
    } else {
      use(answer)
      error.value = null
    }
    loading.value = false
    return true
  }
  return { loading, error, load }
}

const entryKey = (entry) => `${entry.batch_id}/${entry.id}`

/**
 * A list read backwards in time, a page at a time: `ask(before)` answers
 * `{ data, next }`, and `keyOf` tells its rows apart.
 *
 * - `start()`: from nothing, for the first load or a changed question.
 * - `refresh()`: what is new goes on top; the pages already read stay.
 * - `loadMore()`: the next page back.
 * - `retry()`: whichever of them failed, again.
 */
export function usePages(ask, keyOf = entryKey) {
  const rows = ref([])
  const next = ref(null)
  const more = ref(false)
  const { loading, error, load } = useLoad()
  let last = start

  const unseen = (page) => {
    const seen = new Set(rows.value.map(keyOf))
    return page.data.filter((row) => !seen.has(keyOf(row)))
  }
  const replace = (page) => {
    rows.value = page.data
    next.value = page.next
  }

  function start() {
    last = start
    more.value = false
    loading.value = true
    replace({ data: [], next: null })
    return load(() => ask(), replace)
  }

  function refresh() {
    if (more.value) return
    return load(
      () => ask(),
      (page) => {
        const fresh = unseen(page)
        // Not one row in common, and more behind them: rows in between were
        // missed, so the list starts again from the newest.
        const gap = fresh.length === page.data.length && page.next
        if (gap || !rows.value.length) replace(page)
        else rows.value = fresh.concat(rows.value)
      },
      { quiet: true },
    )
  }

  async function loadMore() {
    last = loadMore
    more.value = true
    const mine = await load(
      () => ask(next.value.before),
      (page) => {
        rows.value = rows.value.concat(unseen(page))
        next.value = page.next
      },
    )
    if (mine) more.value = false
  }

  return { rows, next, more, loading, error, start, refresh, loadMore, retry: () => last() }
}
