import { mount } from '@vue/test-utils'
import { nextTick, ref } from 'vue'
import { expect, test } from 'vitest'
import { titled, usePageTitle } from './title.js'

test('the page, its section, then the app', () => {
  expect(titled('POST /orders 500', '', 'Requests')).toBe('POST /orders 500 · Requests · Lookout')
  expect(titled()).toBe('Lookout')
})

test('a page names itself once it knows what it is', async () => {
  document.title = 'Case · Lookout'
  const found = ref(null)
  const page = mount({ template: '<p />', setup: () => usePageTitle(() => found.value && [found.value]) })
  expect(document.title).toBe('Case · Lookout')
  found.value = 'Order missing'
  await nextTick()
  expect(document.title).toBe('Order missing · Lookout')
  page.unmount()
  found.value = 'Late'
  await nextTick()
  expect(document.title).toBe('Order missing · Lookout')
})
