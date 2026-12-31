import { mount } from '@vue/test-utils'
import { expect, test, vi } from 'vitest'
import { useLoad, usePages } from './load.js'

function within(use) {
  let made
  const page = mount({ template: '<p />', setup: () => void (made = use()) })
  return { ...made, page }
}
function later() {
  let resolve, reject
  const promise = new Promise((yes, no) => ([resolve, reject] = [yes, no]))
  return { promise, resolve, reject }
}

test('only the answer to the last question is used', async () => {
  const { loading, error, load } = within(useLoad)
  const [slow, fast, use] = [later(), later(), vi.fn()]
  const first = load(() => slow.promise, use)
  const second = load(() => fast.promise, use)
  fast.resolve('new')
  await expect(second).resolves.toBe(true)
  slow.reject(new Error('late'))
  await expect(first).resolves.toBe(false)
  expect(use.mock.calls).toEqual([['new']])
  expect([loading.value, error.value]).toEqual([false, null])
})

test('an answer after the page is gone is dropped', async () => {
  const { load, page } = within(useLoad)
  const [slow, use] = [later(), vi.fn()]
  const asked = load(() => slow.promise, use)
  page.unmount()
  slow.resolve('x')
  await asked
  expect(use).not.toHaveBeenCalled()
})

test('a failure is kept until something comes, and a quiet one is not shown', async () => {
  const { error, loading, load } = within(useLoad)
  const broken = async () => {
    throw new Error('down')
  }
  const failed = vi.fn()
  await load(broken, vi.fn(), { quiet: true, failed })
  expect(error.value).toBeNull()
  expect(failed).toHaveBeenCalledWith(new Error('down'))
  await load(broken, vi.fn())
  expect(error.value.message).toBe('down')
  expect(loading.value).toBe(false)
  await load(async () => 1, vi.fn())
  expect(error.value).toBeNull()
})

const row = (id) => ({ batch_id: 'b', id })
const page = (ids, before = null) => ({ data: ids.map(row), next: before && { before } })
const ids = (rows) => rows.value.map((r) => r.id)

test('older pages join the end, and new rows the top', async () => {
  const ask = vi.fn()
  const { rows, next, more, start, refresh, loadMore } = within(() => usePages(ask))
  ask.mockResolvedValueOnce(page([5, 4], 't4'))
  await start()
  ask.mockResolvedValueOnce(page([4, 3], null))
  const older = loadMore()
  expect(more.value).toBe(true)
  // A refresh now would drop the page on its way.
  expect(refresh()).toBeUndefined()
  await older
  expect(ask).toHaveBeenLastCalledWith('t4')
  expect([ids(rows), next.value, more.value]).toEqual([[5, 4, 3], null, false])
  ask.mockResolvedValueOnce(page([6, 5], 't5'))
  await refresh()
  expect([ids(rows), next.value]).toEqual([[6, 5, 4, 3], null])
})

test('more news than one page holds starts the list again, so nothing is missing in between', async () => {
  const ask = vi.fn().mockResolvedValueOnce(page([2, 1]))
  const { rows, next, start, refresh } = within(() => usePages(ask))
  await start()
  ask.mockResolvedValueOnce(page([9, 8], 't8'))
  await refresh()
  expect([ids(rows), next.value]).toEqual([[9, 8], { before: 't8' }])
})

test('the first rows of an empty list, and a refresh that fails', async () => {
  const ask = vi.fn().mockResolvedValueOnce(page([]))
  const { rows, error, start, refresh } = within(() => usePages(ask))
  await start()
  ask.mockResolvedValueOnce(page([1]))
  await refresh()
  ask.mockRejectedValueOnce(new Error('down'))
  await refresh()
  expect([ids(rows), error.value]).toEqual([[1], null])
})

test('trying again does what failed again', async () => {
  const ask = vi.fn().mockRejectedValueOnce(new Error('down'))
  const { rows, error, start, loadMore, retry } = within(() => usePages(ask))
  await start()
  expect(error.value.message).toBe('down')
  ask.mockResolvedValueOnce(page([2], 't2'))
  await retry()
  ask.mockRejectedValueOnce(new Error('down'))
  await loadMore()
  expect(ids(rows)).toEqual([2])
  ask.mockResolvedValueOnce(page([1]))
  await retry()
  expect([ids(rows), error.value]).toEqual([[2, 1], null])
})

test('another question while an older page is on its way', async () => {
  const ask = vi.fn().mockResolvedValueOnce(page([2], 't2'))
  const { rows, more, start, loadMore } = within(() => usePages(ask))
  await start()
  const slow = later()
  ask.mockReturnValueOnce(slow.promise)
  const older = loadMore()
  ask.mockResolvedValueOnce(page([7]))
  await start()
  slow.resolve(page([1]))
  await older
  expect([ids(rows), more.value]).toEqual([[7], false])
})
