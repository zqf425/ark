import { requireValid, restrictKeys } from './proxy.js'

export function decode64(source) {
  requireValid(typeof source === 'string' && /^[\w+/-]+={0,2}$/.test(source))
  const binary = atob(source.replace(/-/g, '+').replace(/_/g, '/'))
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i)
  return new TextDecoder('utf-8', { fatal: true }).decode(bytes)
}

function parseSS(value) {
  const [payload, name = ''] = value.split('#')
  requireValid(!payload.includes('?'))
  const body = payload.includes('@') ? payload : decode64(payload)
  const match = /^(.+)@([^@:/]+):(\d+)\/?$/.exec(body)
  requireValid(match)
  const [, auth, server, port] = match
  const credentials = auth.includes(':') ? decodeURIComponent(auth) : decode64(auth)
  const split = credentials.indexOf(':')
  requireValid(split > 0)
  return { type: 'ss', server, port, name: decodeURIComponent(name),
    cipher: credentials.slice(0, split), password: credentials.slice(split + 1) }
}

function socket(network, path, host) {
  if (network !== 'ws') {
    requireValid(!host && (!path || path === '/'))
    return undefined
  }
  return { path: path || '/', ...(host && { headers: { Host: host } }) }
}

function parseVMess(value) {
  const data = JSON.parse(decode64(value))
  restrictKeys(data, ['v', 'ps', 'add', 'port', 'id', 'aid', 'scy', 'net', 'type', 'host', 'path',
    'tls', 'sni', 'fp', 'alpn', 'allowInsecure'])
  requireValid([undefined, '2', 2].includes(data.v))
  requireValid([undefined, 'none', ''].includes(data.type))
  requireValid([undefined, false, 0, '0', 'false'].includes(data.allowInsecure))
  return {
    type: 'vmess', name: data.ps, server: data.add, port: data.port, uuid: data.id,
    network: data.net, tls: data.tls === 'tls', alterId: data.aid, cipher: data.scy || 'auto',
    'ws-opts': socket(data.net, data.path, data.host), servername: data.sni || undefined,
    'client-fingerprint': data.fp || undefined, alpn: data.alpn ? data.alpn.split(',') : undefined
  }
}

function parseTLS(uri) {
  const url = new URL(uri)
  requireValid(['', '/'].includes(url.pathname) && !url.password && url.username)
  const pairs = url.searchParams
  const opts = Object.fromEntries(pairs)
  requireValid(Object.keys(opts).length === pairs.size)
  restrictKeys(opts, ['security', 'encryption', 'type', 'sni', 'host', 'path', 'allowInsecure',
    'insecure', 'alpn', 'fp', 'headerType'])
  for (const flag of [opts.insecure, opts.allowInsecure]) {
    requireValid([undefined, '0', 'false'].includes(flag))
  }
  requireValid(!opts.headerType || opts.headerType === 'none')
  const type = url.protocol.slice(0, -1)
  requireValid(opts.security === 'tls' || type === 'trojan' && opts.security === undefined)
  requireValid(opts.encryption === undefined || opts.encryption === 'none' && type === 'vless')
  const credential = decodeURIComponent(url.username)
  return {
    type, name: decodeURIComponent(url.hash.slice(1)), server: url.hostname, port: url.port,
    [type === 'trojan' ? 'password' : 'uuid']: credential, tls: true, network: opts.type,
    'ws-opts': socket(opts.type, opts.path, opts.host), sni: opts.sni || undefined,
    'client-fingerprint': opts.fp || undefined, alpn: opts.alpn?.split(',')
  }
}

export function parseLink(uri) {
  requireValid(uri.length <= 8192 && !/[\x00-\x1f\x7f]/.test(uri))
  if (uri.startsWith('ss://')) return parseSS(uri.slice(5))
  if (uri.startsWith('vmess://')) return parseVMess(uri.slice(8))
  requireValid(/^(?:trojan|vless):\/\/[^@\s]+@[^/?:#@\s]+:\d{1,5}(?:[/?#]|$)/.test(uri))
  return parseTLS(uri)
}

export function shareLink(p, label) {
  const endpoint = p.server + ':' + p.port
  if (p.type === 'ss') {
    const auth = btoa(p.cipher + ':' + p.password).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')
    return 'ss://' + auth + '@' + endpoint + '#' + label
  }
  const ws = p['ws-opts']
  const sni = p.servername ?? p.sni
  const alpn = p.alpn?.join(',')
  const fp = p['client-fingerprint']
  if (p.type === 'vmess') {
    return 'vmess://' + btoa(JSON.stringify({
      v: '2', ps: label, add: p.server, port: String(p.port), id: p.uuid, aid: '0', scy: p.cipher,
      net: p.network, type: 'none', host: ws?.headers?.Host, path: ws?.path, tls: 'tls', sni, fp, alpn
    }))
  }
  const opts = new URLSearchParams({ security: 'tls', type: p.network })
  if (p.type === 'vless') opts.set('encryption', 'none')
  if (sni) opts.set('sni', sni)
  if (fp) opts.set('fp', fp)
  if (alpn) opts.set('alpn', alpn)
  if (ws) opts.set('path', ws.path)
  if (ws?.headers) opts.set('host', ws.headers.Host)
  return p.type + '://' + encodeURIComponent(p.uuid ?? p.password) + '@' + endpoint + '?' + opts + '#' + label
}
