import { parseSource, mergeSources } from './config.js'
import { checkedHost } from './proxy.js'

// Published by the project as a free subscription. The host displays
// the exact URL for one-time consent before the search starts.
const fallbackUrl = 'https://raw.githubusercontent.com/firefoxmmx2/v2rayshare_subcription/main/subscription/vray_sub.txt'
const relevant = /节点|订阅|代理|翻墙|科学上网|clash|mihomo|v2ray|vless|vmess|ssr|shadowsocks|proxy|proxies|vpn|trojan/i

function searchInput({ region, days, locale }) {
  const since = new Date(Date.now() - days * 86400000).toISOString().slice(0, 10)
  const subject = locale === 'en'
    ? 'free public proxy subscription raw clash yaml v2ray nodes'
    : '免费公开分享 节点订阅 clash yaml v2ray 原始文件'
  return { query: [subject, region, 'after:' + since].filter(Boolean).join(' '), region, since, locale }
}

function waitFor(signal, pending) {
  return new Promise((resolve, reject) => {
    const stop = () => reject(signal.reason)
    signal.addEventListener('abort', stop, { once: true })
    if (signal.aborted) stop()
    pending.then(resolve, reject).finally(() => signal.removeEventListener('abort', stop))
  })
}

async function discover({ ark, options, signal, progress }) {
  const creating = ark.agent.run({
    action: 'discover', input: searchInput(options), fallbackUrl: options.manual ? undefined : fallbackUrl
  })
  const stop = () => creating.then(task => task.cancel()).catch(() => {})
  signal.addEventListener('abort', stop, { once: true })
  let unsubscribe
  try {
    const task = await waitFor(signal, creating)
    unsubscribe = task.onProgress(phase => {
      if (!signal.aborted) progress({ phase: phase === 'queued' ? 'queued' : 'searching' })
    })
    const { sources } = await waitFor(signal, task.result())
    return sources.filter(s => !s.title || relevant.test(s.title + " " + s.host)).slice(0, 12)
  } finally {
    if (typeof unsubscribe === 'function') unsubscribe()
    signal.removeEventListener('abort', stop)
  }
}

export function validateManual(value) {
  if (!value) return
  const url = new URL(value)
  if (url.protocol !== 'https:' || url.username || url.password || url.port || url.search ||
      url.hash || value.length > 1024) throw new Error('unsupported_url')
  checkedHost(url.hostname)
  return { host: url.hostname, url: url.href }
}

const resource = /(?:\.(?:ya?ml|txt)|\/(?:subscribe|subscription|sub|clash|v2ray|nodes|base64|all))\/?$/i

function subscriptionLink(link) {
  return resource.test(link.title) && !/\/(?:blob|tree|actions|issues)\//i.test(link.title) &&
    !/\/(?:\.github|\.gitlab|workflows|scripts|docs|examples|tests?)\//i.test(link.title) &&
    !/\/(?:readme|license|requirements|changelog|robots)\./i.test(link.title)
}

function relevance({ host, title }) {
  let score = host.startsWith('raw.') ? 5 : 0
  if (/clash|mihomo|v2ray|subscribe|subscri|proxy|proxies|nodes/i.test(title)) score += 3
  if (/\.ya?ml$/i.test(title)) score += 2
  if (/\/(?:rules?|geo|conf|template|config)\//i.test(title)) score -= 5
  return score
}

function childrenFor(rows) {
  const seen = new Set()
  const children = []
  for (const { links } of rows) {
    for (const ref of links.filter(subscriptionLink).sort((a, b) => relevance(b) - relevance(a)).slice(0, 4)) {
      const key = ref.host + '/' + ref.title
      if (seen.has(key)) continue
      seen.add(key)
      children.push(ref)
    }
  }
  return children.sort((a, b) => relevance(b) - relevance(a)).slice(0, 6)
}

async function inspect({ ark, signal }, item) {
  const { host } = item
  try {
    const { content, links } = await waitFor(signal, item.url
      ? ark.sources.inspectUrl(item.url)
      : ark.sources.inspect(item.source_ref))
    signal.throwIfAborted()
    const { nodes, rejected } = parseSource(content)
    if (nodes.length > 0) return { host, status: 'parsed', nodes, rejected, links: [] }
    const landing = Array.isArray(links) && links.length > 0
    return { host, status: landing ? 'landing' : 'unsupported', nodes,
      rejected: landing ? 0 : rejected, links: landing ? links : [] }
  } catch (error) {
    signal.throwIfAborted()
    const status = error.code === 'denied' ? 'denied' : 'failed'
    return { host, status, nodes: [], rejected: 0, links: [] }
  }
}

// A bounded queue limits concurrency without discarding partial results.
// Never trust model text as a URL, and never traverse links recursively.
async function readBatch(ctx, items, initial) {
  if (!items.length) return []
  const rows = []
  let next = 0
  let done = 0
  async function readNext() {
    while (next < items.length) {
      ctx.signal.throwIfAborted()
      const index = next++
      rows[index] = await inspect(ctx, items[index])
      ctx.signal.throwIfAborted()
      done++
      ctx.progress({ phase: 'reading', done: initial + done, total: initial + items.length })
    }
  }
  ctx.progress({ phase: 'reading', done: initial, total: initial + items.length })
  await Promise.all(Array.from({ length: Math.min(3, items.length) }, readNext))
  return rows
}

export async function collect(ark, options, progress, signal) {
  signal.throwIfAborted()
  const ctx = { ark, options, progress, signal }
  const manual = validateManual(options.manual)
  let items = []
  let searchFailed = false
  if (!options.manualOnly) {
    try {
      items = await discover(ctx)
    } catch (error) {
      signal.throwIfAborted()
      if (['denied', 'cancelled'].includes(error.code) || (!manual && error.code !== 'failed')) throw error
      searchFailed = true
    }
  }
  signal.throwIfAborted()
  if (manual) items.unshift(manual)
  const rows = await readBatch(ctx, items, 0)
  const extra = childrenFor(rows)
  if (extra.length) rows.push(...await readBatch(ctx, extra, rows.length))
  signal.throwIfAborted()
  const usedFallback = !manual && !rows.some(row => row.nodes.length > 0)
  if (usedFallback) {
    const fallback = validateManual(fallbackUrl)
    rows.push(...await readBatch(ctx, [fallback], rows.length))
  }
  signal.throwIfAborted()
  const unique = mergeSources(rows)
  const duplicates = rows.reduce((sum, row) => sum + row.nodes.length, 0) - unique.length
  const sources = rows.map(({ host, status, nodes, rejected }) => ({ host, status, count: nodes.length, rejected }))
  // Cap rendered/exportable entries separately from the parser input budget.
  return { nodes: unique.slice(0, 600), limited: unique.length > 600, sources, duplicates, searchFailed, usedFallback }
}

export function visibleRows(nodes, { host, type, region, term }) {
  const search = term?.trim().toLowerCase()
  return nodes.filter(node =>
    (!host || node.sources.includes(host)) &&
    (!type || node.proxy.type === type) &&
    (!region || node.region === region) &&
    (!search || node.proxy.server.includes(search)))
}

export function summarize(result) {
  return {
    time: Date.now(), nodes: result.nodes.length, sources: result.sources.length,
    rejected: result.sources.reduce((sum, row) => sum + row.rejected, 0),
    duplicates: result.duplicates
  }
}

export function readSummary(value) {
  try {
    return JSON.parse(value).slice(0, 10).filter(row => row && row.time > 0 && row.time <= 8640000000000000 &&
      [row.time, row.nodes, row.sources, row.rejected, row.duplicates].every(n => Number.isSafeInteger(n) && n >= 0))
      .map(({ time, nodes, sources, rejected, duplicates }) => ({ time, nodes, sources, rejected, duplicates }))
  } catch {
    return []
  }
}
