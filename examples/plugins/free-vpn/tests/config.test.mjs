import test from 'node:test'
import assert from 'node:assert/strict'
import { parse } from 'yaml'
import { parseSource, exportClash, exportLinks, mergeSources } from '../src/config.js'
import { subscription, ss, trojan, vless, vmess, id } from './fixtures.mjs'

const nodes = text => parseSource(text).nodes
const base64 = value => Buffer.from(value, 'utf8').toString('base64url')
const yaml = obj => 'proxies:\n  - ' + JSON.stringify(obj)
const sample = { type: 'trojan', name: 'SG', server: 'edge.example.org', password: 'abc#@',
  port: 443, sni: 'origin.example.org' }

test('plain URI, complete base64 subscription and legacy SS links agree', () => {
  const parsed = nodes(subscription)
  assert.deepEqual(parsed.map(n => n.proxy.type), ['ss', 'trojan', 'vless', 'vmess'])
  assert.deepEqual(parsed.map(n => n.region), ['US', 'SG', 'JP', 'DE'])
  assert.equal(parsed[1].proxy.password, 'abc#@')
  assert.equal(parsed[2].proxy['ws-opts'].headers.Host, 'ws.example.org')
  assert.deepEqual(nodes(base64(subscription)), parsed)
  assert.deepEqual(nodes('ss://' + base64('aes-256-gcm:secret!@cdn.example.org:5388') + '#US'), nodes(ss))
})

test('round-trips the supported subset through Mihomo and Hiddify with stable, unique labels', () => {
  const parsed = nodes(subscription)
  const clash = exportClash(parsed)
  const config = parse(clash)
  assert.match(clash, /^proxies:$/m)
  assert.equal(config.proxies.length, 4)
  assert.deepEqual(config['proxy-groups'][0].proxies, config.proxies.map(p => p.name))
  assert.equal(new Set(config['proxy-groups'][0].proxies).size, 4)
  assert.deepEqual(nodes(clash), parsed)
  assert.deepEqual(nodes(exportLinks(parsed)), parsed)
  assert.throws(() => exportClash([]))
  assert.throws(() => exportLinks([]))
})

test('preserves WS and TLS options without ambiguous aliases or downgrade switches', () => {
  const parsed = nodes(trojan.replace('?sni', '?type=ws&path=%2Fproxy&fp=chrome&alpn=h2,http%2F1.1&sni'))
  assert.equal(parsed.length, 1)
  assert.deepEqual(nodes(exportClash(parsed)), parsed)
  assert.deepEqual(nodes(exportLinks(parsed)), parsed)
  assert.equal(nodes(yaml({ ...sample, servername: '' })).length, 0)
  assert.equal(nodes(yaml({ ...sample, servername: 'different.example.org' })).length, 0)
  assert.equal(nodes(yaml({ ...sample, network: 'ws', 'ws-opts': { path: '/a%0a' } })).length, 0)
  assert.equal(nodes(yaml({ ...sample, udp: 'yes' })).length, 0)
})

test('deduplication ignores source and display name, preserves credentials and source attribution', () => {
  const merged = mergeSources([
    { host: 'a.org', nodes: nodes(trojan) },
    { host: 'b.org', nodes: nodes(yaml({ ...sample, name: 'HK' })) },
    { host: 'b.org', nodes: nodes(trojan.replace('abc', 'other')) }
  ])
  assert.equal(merged.length, 2)
  assert.deepEqual(merged[0].sources, ['a.org', 'b.org'])
})

test('malformed or unknown nodes do not discard the next valid record', () => {
  const result = parseSource(['vmess://oops', 'trojan://%xx@x.org:443', 'socks://else', ss].join('\n'))
  assert.equal(result.rejected, 3)
  assert.deepEqual(result.nodes, nodes(ss))
})

test('refuses insecure ciphers, TLS downgrades, invalid transports, plugin actions and bad UUIDs', () => {
  for (const bad of [
    'ss://' + base64('rc4-md5:plain') + '@example.org:8888',
    ss.replace('#', '?plugin=obfs#'), vless.replace(id, 'broken'),
    vless.replace('tls', 'reality'), vless.replace('tls', 'none'),
    vless.replace('tls', 'tls&security=none'), vless.replace('ws&', 'h2&'),
    vless.replace('%2Fapi', '%2F%0D%0Afoo'), trojan.replace('?sni', '?allowInsecure=1&sni'),
    trojan.replace('?sni', '?insecure=true&sni'), trojan.replace('origin.example.org', 'localhost'),
    vmess + '!', 'vmess://' + base64(JSON.stringify({ ...JSON.parse(atob(vmess.slice(8))), tls: '' })),
    yaml({ ...sample, 'skip-cert-verify': true }), yaml({ ...sample, tls: false }),
    yaml({ ...sample, 'dialer-proxy': 'DIRECT' }), yaml({ ...sample, password: 'p\nsecret' }),
    yaml({ ...sample, type: 'ss', plugin: 'x' }), yaml({ ...sample, port: 65536 })
  ]) assert.equal(nodes(bad).length, 0)
})

test('rejects local, ambiguous, reserved and malformed endpoints', () => {
  for (const host of [
    '0.0.0.0', '127.0.0.1', 'localhost', '100.64.1.2', '192.168.0.1', '192.0.2.1',
    '0127.0.0.1', '169.254.169.254', '10.0.0.1', '172.20.3.1', '224.0.0.2', '127.1',
    '0x7f000001', '0x7f.0.0.1', '2130706433', '[::1]', 'home.local', 'host.lan',
    'app.internal', 'x.org@localhost', 'a..org', 'a.org/xyz', 'a.org:444', 'e.org\nbad'
  ]) assert.equal(nodes(yaml({ ...sample, server: host })).length, 0, host)
  assert.equal(nodes(trojan.replace('edge.example.org', '1.1.1.1')).length, 1)
})

test('rebuilds profiles without foreign rules, providers, DNS, controller or label contents', () => {
  const text = yaml({ ...sample, name: 'proxy\\n#bad <b>untrusted</b>' }) + '\n' + [
    'external-controller: evil.org:8080', 'proxy-providers: {bad: malicious}',
    'dns: {enable: true}', 'rules: [bad]', 'allow-lan: true'
  ].join('\n')
  const rebuilt = exportClash(nodes(text))
  assert.doesNotMatch(rebuilt, /external-controller|evil|bad|proxy-providers|dns|untrusted/)
  assert.equal(parse(rebuilt)['allow-lan'], false)
})

test('skips documents with aliases, custom tags, ambiguous keys, oversized content and markup', () => {
  const item = JSON.stringify(sample)
  for (const doc of [
    'proxies: [&entry ' + item + ', *entry]', 'proxies: [!!map ' + item + ']',
    yaml(sample) + '\nproxies: [' + item + ']', yaml(sample) + '\n---\nx: 1',
    '<html>\n' + ss + '\n</html>', 'a'.repeat(2 ** 21) + '\n' + trojan
  ]) assert.equal(nodes(doc).length, 0)
})
