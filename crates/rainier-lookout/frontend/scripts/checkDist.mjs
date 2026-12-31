// Refuse a commit whose `assets/dist` is not what `src/` builds to: the crate
// compiles in the committed files, so a forgotten `npm run build` ships the old
// dashboard. Builds into a temporary directory and compares it with what is
// staged; `npm run build` is what puts a difference right.
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { build } from 'vite'

const root = fileURLToPath(new URL('..', import.meta.url))
const out = mkdtempSync(path.join(tmpdir(), 'lookout-dist-'))
try {
  for (const configFile of ['vite.config.js', 'vite.replay.config.js']) {
    await build({ root, configFile: path.join(root, configFile), logLevel: 'warn', build: { outDir: out } })
  }
  execFileSync(process.execPath, [path.join(root, 'scripts/notices.mjs'), out])

  const git = (...args) => execFileSync('git', args, { cwd: path.join(root, '../assets/dist'), maxBuffer: 64 * 1024 * 1024 })
  const staged = String(git('ls-files')).split('\n').filter(Boolean)
  const built = readdirSync(out)
  const different = [...new Set([...staged, ...built])].filter(
    (name) => !staged.includes(name) || !built.includes(name) || !git('show', `:./${name}`).equals(readFileSync(path.join(out, name))),
  )
  if (different.length) {
    console.error(`assets/dist is not what src/ builds to: ${different.join(', ')}\nRun npm run build, then git add ../assets/dist.`)
    process.exitCode = 1
  } else {
    console.log('assets/dist is what src/ builds to')
  }
} finally {
  rmSync(out, { recursive: true, force: true })
}
