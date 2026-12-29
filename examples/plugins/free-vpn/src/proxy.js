// One allowlist for both share links and Clash input. Only newly constructed
// fields ever reach an exporter. Source-supplied names serve as region hints.
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i
const ssCiphers = ['aes-128-gcm', 'aes-256-gcm', 'chacha20-ietf-poly1305']
const vmCiphers = ['auto', 'aes-128-gcm', 'chacha20-poly1305']
const common = ['type', 'server', 'port', 'name', 'udp']
const tls = ['tls', 'servername', 'sni', 'network', 'ws-opts', 'skip-cert-verify', 'alpn', 'client-fingerprint']
const specific = new Map([
  ['ss', ['password', 'cipher']],
  ['trojan', [...tls, 'password']],
  ['vless', [...tls, 'uuid']],
  ['vmess', [...tls, 'uuid', 'alterId', 'cipher']]
])

export const regions = [
  ['HK', '香港', 'Hong Kong'], ['TW', '台湾', 'Taiwan'], ['JP', '日本', 'Japan'],
  ['SG', '新加坡', 'Singapore'], ['US', '美国', 'United States'], ['KR', '韩国', 'South Korea'],
  ['DE', '德国', 'Germany'], ['GB', '英国', 'United Kingdom'], ['FR', '法国', 'France'],
  ['NL', '荷兰', 'Netherlands'], ['CA', '加拿大', 'Canada'], ['AU', '澳大利亚', 'Australia'],
  ['IN', '印度', 'India'], ['RU', '俄罗斯', 'Russia'], ['TR', '土耳其', 'Türkiye']
]

function regionOf(name) {
  if (typeof name !== 'string') return ''
  const label = name.slice(0, 160).toUpperCase()
  for (const [code, zh, en] of regions) {
    const flag = [...code].map(letter => String.fromCodePoint(127397 + letter.charCodeAt(0))).join('')
    if (label.includes(zh) || label.includes(flag) || label.includes(en.toUpperCase()) ||
      new RegExp('(?:^|[^A-Z])' + code + '(?:[^A-Z]|$)').test(label)) return code
  }
  return ''
}

export function requireValid(value) {
  if (!value) throw new Error('invalid_node')
}

export function restrictKeys(object, allowed) {
  requireValid(object && typeof object === 'object' && !Array.isArray(object))
  requireValid(Object.keys(object).every(key => allowed.includes(key)))
}

function publicV4(host) {
  const [a, b, c, d] = host.split('.').map(Number)
  if (![a, b, c, d].every(part => part <= 255)) return false
  if (a === 0 || a === 10 || a === 127 || a >= 224) return false
  if (a === 100 && b >= 64 && b < 128) return false
  if (a === 169 && b === 254 || a === 172 && b >= 16 && b < 32) return false
  if (a === 192 && (b === 168 || b === 0 || b === 88 && c === 99)) return false
  if (a === 198 && (b === 18 || b === 19 || b === 51 && c === 100)) return false
  return !(a === 203 && b === 0 && c === 113)
}

// Literal public IPv4 or conservative ASCII DNS syntax. We do not resolve,
// dial or claim that a domain will resolve to a public address on import.
export function checkedHost(value) {
  requireValid(typeof value === 'string' && value.length <= 253)
  const host = value.toLowerCase()
  if (/^(?:0|[1-9]\d{0,2})(?:\.(?:0|[1-9]\d{0,2})){3}$/.test(host)) {
    requireValid(publicV4(host))
  } else {
    requireValid(/\.[a-z]{2,63}$/.test(host))
    requireValid(!/\.(?:localhost|local|lan|intranet|internal|home|arpa|invalid|test|onion)$/.test(host))
    requireValid(host.split('.').every(part => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(part)))
  }
  return host
}

function checkedSocket(options = {}) {
  restrictKeys(options, ['headers', 'path'])
  const path = options.path ?? '/'
  requireValid(typeof path === 'string' && /^\/[!-~]{0,511}$/.test(path))
  requireValid(!/[\\#\s\x00-\x1f\x7f]/.test(decodeURIComponent(path)))
  const headers = options.headers ?? {}
  restrictKeys(headers, ['Host'])
  return { path, ...(headers.Host !== undefined && { headers: { Host: checkedHost(headers.Host) } }) }
}

function transport(value, proxy) {
  requireValid(value.tls === true || (value.type === 'trojan' && value.tls === undefined))
  requireValid(value['skip-cert-verify'] === undefined || value['skip-cert-verify'] === false)
  if (value.type !== 'trojan') proxy.tls = true
  proxy['skip-cert-verify'] = false
  proxy.network = value.network ?? 'tcp'
  requireValid(['tcp', 'ws'].includes(proxy.network))
  if (proxy.network === 'ws') proxy['ws-opts'] = checkedSocket(value['ws-opts'])
  else requireValid(value['ws-opts'] === undefined)
  requireValid(value.servername === undefined || value.sni === undefined || value.servername === value.sni)
  const sni = value.servername ?? value.sni
  if (sni !== undefined) proxy[value.type === 'trojan' ? 'sni' : 'servername'] = checkedHost(sni)
  if (value.alpn !== undefined) {
    requireValid(Array.isArray(value.alpn) && value.alpn.length > 0 && value.alpn.length <= 2)
    requireValid(value.alpn.every(name => ['h2', 'http/1.1'].includes(name)))
    proxy.alpn = [...value.alpn]
  }
  const fp = value['client-fingerprint']
  if (fp !== undefined) {
    requireValid(['chrome', 'safari', 'firefox', 'ios', 'edge', 'android'].includes(fp))
    proxy['client-fingerprint'] = fp
  }
}

export function normalize(value) {
  requireValid(specific.has(value?.type))
  restrictKeys(value, common.concat(specific.get(value.type)))
  requireValid(['number', 'string'].includes(typeof value.port) && /^[1-9]\d{0,4}$/.test(value.port))
  const proxy = { type: value.type, server: checkedHost(value.server), port: Number(value.port) }
  requireValid(proxy.port <= 65535)
  requireValid(value.udp === undefined || typeof value.udp === 'boolean')
  if (['ss', 'trojan'].includes(proxy.type)) {
    requireValid(typeof value.password === 'string' && /^[!-~]{1,256}$/.test(value.password))
    proxy.password = value.password
  } else {
    requireValid(typeof value.uuid === 'string' && uuid.test(value.uuid))
    proxy.uuid = value.uuid.toLowerCase()
  }
  if (proxy.type === 'ss') {
    requireValid(ssCiphers.includes(value.cipher))
    proxy.cipher = value.cipher
  } else {
    transport(value, proxy)
  }
  if (proxy.type === 'vmess') {
    requireValid([undefined, 0, '0'].includes(value.alterId))
    proxy.alterId = 0
    proxy.cipher = value.cipher ?? 'auto'
    requireValid(vmCiphers.includes(proxy.cipher))
  }
  return { region: regionOf(value.name), proxy }
}
