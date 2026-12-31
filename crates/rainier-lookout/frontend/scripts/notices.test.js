// @vitest-environment node
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, test } from 'vitest'

const script = path.join(import.meta.dirname, 'notices.mjs')
const { dependencies, devDependencies } = JSON.parse(readFileSync(path.join(import.meta.dirname, '../package.json'), 'utf8'))
let out
beforeEach(() => (out = mkdtempSync(path.join(tmpdir(), 'lookout-notices-'))))
afterEach(() => rmSync(out, { recursive: true, force: true }))
const read = (file) => readFileSync(path.join(out, file), 'utf8')
function run() {
  execFileSync(process.execPath, [script, out])
}

test('each bundle carries the notices of what is in it, once', () => {
  for (const file of ['lookout.js', 'rum-replay.js']) writeFileSync(path.join(out, file), 'code()\n')
  run()
  const once = read('lookout.js')
  expect(once).toMatch(/^\/\*! Includes:\n \* Vue, MIT[\s\S]*Vue Router, MIT[\s\S]*\*\/\ncode\(\)\n$/)
  expect(once).toContain(`rrweb ${dependencies['@rrweb/replay']}, MIT`)
  expect(read('rum-replay.js')).not.toContain('Vue')
  run()
  expect(read('lookout.js')).toBe(once)
})

// A library added here is in the bundle, and its licence asks for a notice.
test('what ships is what the notices name, and nothing else is a dependency', () => {
  expect(Object.keys(dependencies)).toEqual(['@rrweb/record', '@rrweb/replay', 'vue', 'vue-router'])
})

test('every version is exact', () => {
  for (const version of Object.values({ ...dependencies, ...devDependencies })) expect(version).toMatch(/^\d+\.\d+\.\d+$/)
})
