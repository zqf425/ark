import assert from 'node:assert/strict'
import test from 'node:test'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

test('both install directories are self-contained and use the host SDK only', () => {
  execFileSync(process.execPath, ['build.mjs'])
  for (const root of ['dist', '../news']) {
    const read = path => readFileSync(join(root, path), 'utf8')
    const manifest = JSON.parse(read('plugin.json'))
    assert.deepEqual(manifest.agent.actions[0].tools, ['web_search'])
    assert.ok(read(manifest.agent.actions[0].prompt).includes('web_search'))
    const html = read(manifest.ui.pages[0].bundle)
    assert.match(html, /window\.ark/)
    assert.doesNotMatch(html, /<script[^>]*\bsrc=|<link\b|<iframe\b|\beval\(|\bfetch\(|XMLHttpRequest|localStorage/i)
    assert.equal(html.match(/<\/script>/gi)?.length, 1)
    assert.ok(Buffer.byteLength(html) < 512 * 1024)
  }
})
