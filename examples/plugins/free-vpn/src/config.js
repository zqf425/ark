import { parseDocument, visit, isAlias, isMap, isScalar, stringify } from 'yaml'
import { normalize, requireValid } from './proxy.js'
import { decode64, parseLink, shareLink } from './links.js'

const maxBytes = 2 * 1024 * 1024
const maxRows = 1200

function yamlProxies(text) {
  requireValid(text.length <= 512 * 1024)
  // Walk maps with sets before converting to JS. This bounds nesting and
  // avoids pairwise duplicate-key comparisons in large untrusted documents.
  const doc = parseDocument(text, { uniqueKeys: false, strict: true, prettyErrors: false })
  requireValid(!doc.errors.length && !doc.warnings.length && isMap(doc.contents))
  visit(doc, (_, node, path) => {
    requireValid(path.length < 20 && !isAlias(node) && !node?.anchor && !node?.tag)
    if (!isMap(node)) return
    const fields = new Set()
    for (const { key } of node.items) {
      requireValid(isScalar(key) && typeof key.value === 'string' && !fields.has(key.value))
      requireValid(!['__proto__', 'prototype', 'constructor', '<<'].includes(key.value))
      fields.add(key.value)
    }
  })
  const values = doc.toJS({ maxAliasCount: 0 })
  requireValid(Array.isArray(values.proxies))
  return values.proxies
}

function records(source) {
  const text = source.trim()
  requireValid(text && !/^[ \t]*</m.test(text))
  if (/^(?:["']?proxies["']?\s*:|\{)/m.test(text)) return yamlProxies(text)
  const plain = text.includes('://') ? text : decode64(text.replace(/\s+/g, ''))
  // Bound the number of objects created by hostile streams of empty lines.
  const lines = plain.split(/\r?\n/, 32769)
  requireValid(lines.length <= 32768)
  return lines.map(line => line.trim()).filter(line => line && !line.startsWith('#'))
}

// A single invalid row should not hide the rest of a valid subscription.
export function parseSource(source) {
  const nodes = []
  let rejected = 0
  try {
    requireValid(typeof source === 'string' && source.length <= maxBytes &&
      new TextEncoder().encode(source).length <= maxBytes)
    const rows = records(source)
    rejected += Math.max(0, rows.length - maxRows)
    for (const row of rows.slice(0, maxRows)) {
      try {
        nodes.push(normalize(typeof row === 'string' ? parseLink(row) : row))
      } catch {
        rejected++
      }
    }
  } catch {
    rejected++
  }
  return { nodes, rejected }
}

export function mergeSources(sources) {
  const unique = new Map()
  for (const { host, nodes } of sources) {
    for (const node of nodes) {
      const key = JSON.stringify(node.proxy)
      const found = unique.get(key)
      if (!found) unique.set(key, { ...node, sources: [host] })
      else if (!found.sources.includes(host)) found.sources.push(host)
    }
  }
  return [...unique.values()]
}

function label(node, index) {
  return [node.region, node.proxy.type.toUpperCase(), String(index + 1).padStart(3, '0')]
    .filter(Boolean).join('-')
}

export function exportLinks(nodes) {
  requireValid(nodes.length > 0)
  return nodes.map((node, i) => shareLink(node.proxy, label(node, i))).join('\n') + '\n'
}

export function exportClash(nodes) {
  requireValid(nodes.length > 0)
  const proxies = nodes.map((node, i) => ({ name: label(node, i), ...node.proxy }))
  return stringify({
    'allow-lan': false, mode: 'rule', proxies,
    'proxy-groups': [{ name: 'Node', type: 'select', proxies: proxies.map(p => p.name) }],
    rules: ['MATCH,Node']
  }, { lineWidth: 0, defaultKeyType: 'PLAIN', defaultStringType: 'QUOTE_DOUBLE' })
}
