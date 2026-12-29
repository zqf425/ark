// Parse synthetic profiles only. Never start the core's tunnel or test endpoints.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { exportClash, exportLinks, parseSource } from '../src/config.js'
import { subscription } from './fixtures.mjs'

const core = process.env.HIDDIFY_BIN || 'hiddify-core'
const dir = mkdtempSync(join(tmpdir(), 'ark-example-hiddify-'))
try {
  const { nodes } = parseSource(subscription)
  const expected = ['shadowsocks', 'trojan', 'vless', 'vmess']
  for (const [file, source] of [['nodes.txt', exportLinks(nodes)], ['clash.yaml', exportClash(nodes)]]) {
    writeFileSync(join(dir, file), source)
    const output = file + '.json'
    execFileSync(core, ['parse', file, '-o', output], {
      cwd: dir, windowsHide: true, timeout: 15000
    })
    const parsed = JSON.parse(readFileSync(join(dir, output), 'utf8'))
    const protocols = (parsed.outbounds ?? parsed).map(row => row.type)
    assert.deepEqual(protocols.filter(type => expected.includes(type)).sort(), expected)
    console.log(file, 'OK', expected.join(', '))
  }
} finally {
  rmSync(dir, { recursive: true, force: true })
}
