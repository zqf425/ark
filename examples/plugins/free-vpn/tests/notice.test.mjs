import assert from 'node:assert/strict'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import { build } from 'esbuild'
import { trojan } from './fixtures.mjs'

// Exercise the actual click handler with local fixtures, including the SDK
// distinction between a rejected task and a completed task with no matches.
const { outputFiles } = await build({
  entryPoints: ['src/main.js'], bundle: true, write: false, platform: 'browser', format: 'iife'
})

async function search(locale, code, manual = '') {
  const reads = []
  const ark = {
    locale, theme: 'light',
    storage: { get: async () => '[]', set: async () => {} },
    agent: { run: async () => ({
      onProgress: () => {},
      result: async () => {
        if (code) throw Object.assign(new Error('SDK failure'), { code })
        return { sources: [] }
      }
    }) },
    sources: { inspectUrl: async url => {
      reads.push(url)
      return { content: trojan, links: [] }
    } }
  }
  class Element {
    value = ''
    dataset = {}
    classList = { toggle() {} }
    setAttribute() {}
    append() {}
    replaceChildren() {}
    insertRow() { return { insertCell: () => new Element() } }
  }
  const elements = new Map()
  function querySelector(key) {
    if (!elements.has(key)) elements.set(key, new Element())
    return elements.get(key)
  }
  const document = {
    querySelector, querySelectorAll: () => [], documentElement: new Element(), createElement: () => new Element()
  }
  runInNewContext(outputFiles[0].text, {
    window: { ark }, document, Element, Option: Element, AbortController, URL,
    URLSearchParams, TextEncoder, TextDecoder, atob, btoa
  })
  querySelector('#manual').value = manual
  await querySelector('#start').onclick()
  return { notice: querySelector('#notice').textContent, reads, count: querySelector('#node-count').textContent }
}

for (const locale of ['zh-CN', 'en']) {
  const zh = locale === 'zh-CN'
  test(locale + ' explains a failed search when using the authorized fallback', async () => {
    const { notice, reads, count } = await search(locale, 'failed')
    assert.equal(reads.length, 1)
    assert.equal(count, 1)
    assert.match(notice, zh ? /搜索失败.*备用/ : /Search failed.*fallback/)
    assert.doesNotMatch(notice, zh ? /未找到/ : /No matching/)
  })

  test(locale + ' explains an empty result without reporting a search failure', async () => {
    const { notice, reads } = await search(locale)
    assert.equal(reads.length, 1)
    assert.match(notice, zh ? /未找到.*备用/ : /No matching.*fallback/)
  })

  test(locale + ' a failed search with a supplied source only processes that source', async () => {
    const manual = 'https://manual.example.org/list.txt'
    const { notice, reads } = await search(locale, 'failed', manual)
    assert.deepEqual(reads, [manual])
    assert.match(notice, zh ? /搜索失败.*补充来源/ : /Search failed.*supplied source/)
  })
}

test('denial and cancellation stop both fallback and manual reads', async () => {
  for (const code of ['denied', 'cancelled']) {
    for (const manual of ['', 'https://manual.example.org/list.txt']) {
      const { notice, reads } = await search('en', code, manual)
      assert.deepEqual(reads, [])
      assert.match(notice, code === 'denied' ? /Permission declined/ : /Search cancelled/)
    }
  }
})
