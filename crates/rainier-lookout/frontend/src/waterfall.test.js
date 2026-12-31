import { expect, test } from 'vitest'
import { tree } from './waterfall.js'

const entry = (span_id, parent_span_id, second) => ({ span_id, parent_span_id, occurred_at: `2026-01-01T00:00:0${second}Z` })

test('each entry after its parent, in the order they started', () => {
  const entries = [entry('late', 'root', 3), entry('root', null, 0), entry('early', 'root', 1), entry('inner', 'late', 4), entry(null, null, 2)]
  expect(tree(entries)).toEqual([[1, 0], [2, 1], [0, 1], [3, 2], [4, 0]])
})

test('a parent that was not kept, or is itself, makes a root', () => {
  expect(tree([entry('a', 'gone', 0), entry('b', 'b', 1)])).toEqual([[0, 0], [1, 0]])
})

test('entries in a circle of parents are listed, not lost', () => {
  expect(tree([entry('a', 'b', 0), entry('b', 'a', 1), entry('c', null, 2)])).toEqual([[2, 0], [0, 0], [1, 0]])
})
