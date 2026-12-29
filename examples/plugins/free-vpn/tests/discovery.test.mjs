import assert from 'node:assert/strict'
import test from 'node:test'
import { collect, readSummary, summarize, visibleRows } from '../src/discovery.js'
import { subscription, ss, trojan } from './fixtures.mjs'

const ref = (id, title = '') => ({ source_ref: id, title, host: id + '.example.org' })
const options = { region: 'US', days: 7, locale: 'zh-CN' }
function sdkFor(items, inspect) {
  return {
    agent: { run: async () => ({
      onProgress: f => f('searching'),
      result: async () => ({ text: 'https://model.invalid/payload.txt\n' + ss, sources: items })
    }) },
    sources: { inspect }
  }
}

test('only uses host references and follows one bounded layer of subscription links', async () => {
  const seen = []
  const sdk = sdkFor([ref('root'), ref('unreachable'), ref('other')], async id => {
    seen.push(id)
    if (id === 'unreachable') throw new Error('do not show me')
    if (id === 'other') return { content: ss, links: [] }
    if (id === 'root') return { content: '<html>', links: [
      ref('docs', '/docs/README.md'), ref('list', '/proxy.yaml'), ref('code', '/setup.js')
    ] }
    return { content: subscription, links: [ref('recursive', '/sub.txt')] }
  })
  const progress = []
  const result = await collect(sdk, options, event => progress.push(event), new AbortController().signal)
  assert.deepEqual(seen.sort(), ['list', 'other', 'root', 'unreachable'])
  assert.ok(progress.some(event => event.phase === 'reading'))
  assert.equal(result.sources.length, 4)
  assert.equal(result.nodes.length, 4)
  assert.equal(result.duplicates, 1)
  assert.equal(result.sources.find(s => s.host.startsWith('unreachable.')).status, 'failed')
  assert.doesNotMatch(JSON.stringify(result.sources), /secret|do not show|source_ref/)
})

test('manual URL stays out of model input and summaries include only counts and date', async () => {
  const manual = 'https://manual.example.org/allowed.txt'
  const sdk = sdkFor([], () => assert.fail())
  let query
  const run = sdk.agent.run
  sdk.agent.run = async payload => {
    query = JSON.stringify(payload)
    return run(payload)
  }
  sdk.sources.inspectUrl = async requested => {
    assert.equal(requested, manual)
    return { content: trojan, links: [] }
  }
  const result = await collect(sdk, { ...options, manual }, () => {}, new AbortController().signal)
  assert.doesNotMatch(query, /manual|allowed/)
  assert.equal(result.nodes.length, 1)
  const summary = summarize(result)
  assert.equal(summary.nodes, 1)
  const history = readSummary(JSON.stringify([{ ...summary, secret: 'sensitive' }, null, {}]))
  assert.deepEqual(history, [summary])
  assert.doesNotMatch(JSON.stringify(history), /abc|sensitive|manual|https|edge|example/)
  assert.deepEqual(readSummary('corrupt'), [])
})

test('ignores a model response that contains node strings but has no search references', async () => {
  const sdk = sdkFor([], () => assert.fail())
  const result = await collect(sdk, options, () => {}, new AbortController().signal)
  assert.deepEqual(result.nodes, [])
})

test('cancel during agent search stops the job and cancels before reads', async () => {
  const ctrl = new AbortController()
  let cancelled = 0
  const sdk = sdkFor([], () => assert.fail())
  sdk.agent.run = async () => ({
    onProgress: f => f('searching'), result: () => new Promise(() => {}),
    cancel: async () => { cancelled++ }
  })
  const run = collect(sdk, options, event => {
    if (event.phase === 'searching') ctrl.abort()
  }, ctrl.signal)
  await assert.rejects(run, { name: 'AbortError' })
  assert.equal(cancelled, 1)
})

test('cancelling while reading discards late responses and stops new scheduling', async () => {
  const ctrl = new AbortController()
  let count = 0
  const sdk = sdkFor(Array.from({ length: 30 }, (_, i) => ref('item' + i)), async () => {
    count++
    ctrl.abort()
    return { content: subscription, links: [] }
  })
  await assert.rejects(collect(sdk, options, () => {}, ctrl.signal), { name: 'AbortError' })
  assert.equal(count, 1)
})

test('a manual-only run never starts a model call, and can recover from a failed search', async () => {
  let requests = 0
  const sdk = sdkFor([], () => assert.fail())
  sdk.agent.run = async () => { requests++; throw new Error('unavailable') }
  sdk.sources.inspectUrl = async () => ({ content: subscription, links: [] })
  const manual = 'https://public.example.org/list.txt'
  const run = params => collect(sdk, { ...options, manual, ...params }, () => {}, new AbortController().signal)
  const direct = await run({ manualOnly: true })
  assert.equal(requests, 0)
  assert.equal(direct.nodes.length, 4)
  const fallback = await run({})
  assert.equal(fallback.searchFailed, true)
  assert.equal(fallback.nodes.length, 4)
  for (const url of ['http://example.org', 'https://127.0.0.1', 'https://a:b@example.org/list',
    'https://example.org/list?token=private', 'https://example.org/#secret']) {
    await assert.rejects(run({ manual: url }))
  }
  assert.equal(requests, 1)
})

test('limits the number of direct and linked reads and ignores unrelated metadata', async () => {
  const seen = []
  const sdk = sdkFor(Array.from({ length: 30 }, (_, i) => ref('root' + i)), async id => {
    seen.push(id)
    return { content: '<html>', links: [
      ref('unrelated', '/.github/workflows/test.yml'),
      ref(id + 'x', '/data/vpn.yaml'), ref(id + 'y', '/sub'), ref(id + 'z', '/2026/list.txt')
    ] }
  })
  await collect(sdk, options, () => {}, new AbortController().signal)
  assert.ok(seen.length <= 18)
  assert.ok(!seen.includes('unrelated'))
})

test('selected source, protocol, region and server filters compose', async () => {
  const sdk = sdkFor([ref('list')], async () => ({ content: subscription, links: [] }))
  const { nodes } = await collect(sdk, options, () => {}, new AbortController().signal)
  const filters = { host: 'list.example.org', region: 'SG', type: 'trojan', term: 'Edge' }
  assert.equal(visibleRows(nodes, filters).length, 1)
  assert.equal(visibleRows(nodes, { ...filters, host: 'other.org' }).length, 0)
  assert.equal(visibleRows(nodes, { ...filters, type: 'ss' }).length, 0)
})

test('prefers published raw files over HTML viewers and unrelated navigation', async () => {
  const seen = []
  const sdk = sdkFor([ref('root')], async id => {
    seen.push(id)
    if (id !== 'root') return { content: subscription, links: [] }
    return { content: '<html>', links: [
      ref('viewer', '/repository/blob/main/clash.yaml'),
      ...[1, 2, 3, 4, 5].map(i => ref('other' + i, '/other.txt')),
      { ...ref('file', '/latest/clash.yml'), host: 'raw.example.org' }
    ] }
  })
  await collect(sdk, options, () => {}, new AbortController().signal)
  assert.equal(seen[1], 'file')
  assert.ok(!seen.includes('viewer'))
})

test('only reads the consented public fallback if the search yields no matching nodes', async () => {
  const sdk = sdkFor([ref('unrelated', 'unrelated information')], () => assert.fail())
  const original = sdk.agent.run
  let fallback
  sdk.agent.run = async args => {
    fallback = args.fallbackUrl
    assert.ok(!JSON.stringify(args.input).includes(fallback))
    return original(args)
  }
  sdk.sources.inspectUrl = async url => {
    assert.equal(url, fallback)
    return { content: subscription, links: [] }
  }
  const data = await collect(sdk, options, () => {}, new AbortController().signal)
  assert.equal(data.usedFallback, true)
  assert.equal(data.sources.length, 1)
  assert.equal(data.nodes.length, 4)
})
