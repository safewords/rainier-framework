// Put the MIT notices of what each bundle includes at its top: the licence
// asks that they travel with every copy, and the minifier drops comments.
import { readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

// `node scripts/notices.mjs [directory]`: the committed build, unless told otherwise.
const directory = process.argv[2] || fileURLToPath(new URL('../../assets/dist', import.meta.url))
const { dependencies } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
const RRWEB = `rrweb ${dependencies['@rrweb/replay']}, MIT License, Copyright (c) 2018 Contributors (https://github.com/rrweb-io/rrweb/graphs/contributors) and SmartX Inc.`
const notices = {
  'lookout.js': [
    'Vue, MIT License, Copyright (c) 2018-present Yuxi (Evan) You and Vue contributors.',
    'Vue Router, MIT License, Copyright (c) 2019-present Eduardo San Martin Morote.',
    RRWEB,
  ],
  'rum-replay.js': [RRWEB],
}
for (const [file, lines] of Object.entries(notices)) {
  const target = path.join(directory, file)
  const body = readFileSync(target, 'utf8').replace(/^\/\*! Includes[\s\S]*?\*\/\n/, '')
  writeFileSync(target, `/*! Includes:\n${lines.map((l) => ` * ${l}`).join('\n')}\n */\n${body}`)
}
