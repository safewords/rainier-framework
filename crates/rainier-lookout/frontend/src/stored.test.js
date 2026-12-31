import { afterEach, expect, test, vi } from 'vitest'
import { recall, remember } from './stored.js'

afterEach(() => {
  vi.restoreAllMocks()
  localStorage.clear()
})

test('remembers, and forgets', () => {
  expect(recall('k')).toBeNull()
  remember('k', { window: 30 })
  expect(recall('k')).toEqual({ window: 30 })
  remember('k', null)
  expect(localStorage).toHaveLength(0)
})

test('what is not JSON is nothing remembered', () => {
  localStorage.setItem('k', '{')
  expect(recall('k')).toBeNull()
})

test('a browser that refuses storage remembers nothing, and nothing breaks', () => {
  for (const method of ['getItem', 'setItem', 'removeItem']) {
    vi.spyOn(Storage.prototype, method).mockImplementation(() => {
      throw new DOMException('Refused', 'SecurityError')
    })
  }
  expect(recall('k')).toBeNull()
  remember('k', 1)
  remember('k', null)
})
