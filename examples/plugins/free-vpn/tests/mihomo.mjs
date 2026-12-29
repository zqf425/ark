// Offline check only. Do not touch the user's active profile or start a proxy.
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { parseSource, exportClash } from '../src/config.js'
import { subscription } from './fixtures.mjs'

const core = process.env.MIHOMO_BIN || 'mihomo'
const work = mkdtempSync(join(tmpdir(), 'ark-example-mihomo-'))
try {
  const file = join(work, 'config.yaml')
  const { nodes } = parseSource(subscription)
  assert.equal(nodes.length, 4)
  writeFileSync(file, exportClash(nodes))
  const check = spawnSync(core, ['-t', '-d', work, '-f', file], {
    stdio: 'inherit', windowsHide: true, timeout: 15000
  })
  if (check.error) throw check.error
  assert.equal(check.status, 0)
} finally {
  rmSync(work, { recursive: true, force: true })
}
