import path from 'node:path'
import { expect, test } from 'vitest'
import { missingStories } from '../.storybook/kit/missingStories.js'

test('every component has a stories file beside it', () => {
  expect(missingStories(path.join(import.meta.dirname, '..'))).toEqual([])
})
