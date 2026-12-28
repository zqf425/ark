import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const root = dirname(dirname(fileURLToPath(import.meta.url)))
const run = (cwd, ...args) => spawnSync(process.execPath, ['scripts/check-change-impact.mjs', ...args], {
  cwd, encoding: 'utf8'
})
function report(cwd, ...paths) {
  const { status, stderr, stdout } = run(cwd, '--json', ...paths)
  assert.equal(status, 0, stderr)
  assert.match(stdout, /^\s*\{/, 'machine output must be JSON')
  return JSON.parse(stdout)
}

test('every workspace member plus Web maps to its own design and verification', () => {
  const { members, changes } = report(root, 'web/src/App.tsx')
  assert.ok(members.length >= 24)
  for (const member of members) {
    assert.ok(member.design.includes('docs/modules/' + member.name + '.md'), member.name)
    assert.ok(member.verify.length, member.name)
  }
  assert.equal(changes[0].owner, 'web')
  assert.ok(changes[0].design.includes('docs/modules/web.md'))
  const server = members.find(member => member.name === 'ark-server')
  assert.equal(server.normal.includes('ark-store'), false)
  assert.equal(server.allowed.includes('ark-store'), false)
  assert.ok(server.dev.includes('ark-store'))
  assert.deepEqual(server.build, [])
  assert.ok(members.find(member => member.name === 'arkd').allowed.includes('*'))
})

test('memory plugin navigation includes both consumers, cross-layer checks and workspace escalation', () => {
  const memoryPath = 'crates\\ark-memory-plugin\\src\\lib.rs'
  const { changes: [plugin, assembly], workspace } = report(root, memoryPath, 'apps/arkd/src/wiring/mod.rs')
  assert.equal(plugin.owner, 'ark-memory-plugin')
  assert.ok(plugin.callers.includes('arkd'))
  assert.ok(plugin.design.includes('docs/requirements/plugin-installation.md'))
  assert.ok(plugin.verify.includes('cargo test -p ark-memory-plugin'))
  assert.ok(plugin.verify.includes('cargo test -p arkd dynamic_catalog'))
  for (const file of ['crates/ark-plugin/src/service/host.rs', 'crates/ark-mcp/src/service/host_tool.rs',
    'crates/ark-tool/src/service/registry.rs', 'apps/arkd/src/wiring/turns.rs', 'apps/arkd/src/child.rs']) {
    assert.ok(plugin.trace.includes(file), file)
  }
  assert.equal(plugin.workspace, false)
  assert.equal(assembly.workspace, true)
  assert.match(workspace.command, /cargo test --workspace/)
  const result = run(root, memoryPath)
  assert.equal(result.status, 0, result.stderr)
  for (const field of [plugin.owner, 'arkd', plugin.trace[0], plugin.verify[0], workspace.command]) {
    assert.ok(result.stdout.includes(field), field)
  }
})

test('extension entrypoints lead to the owning adapters and matching tests', () => {
  const { changes: [tool, protocol, event] } = report(root,
    'crates/ark-plugin/src/domain/directory.rs', 'crates/ark-llm/src/config/endpoint.rs',
    'crates/ark-contract/src/event.rs')
  assert.ok(tool.trace.includes('crates/ark-plugin/src/service/directory.rs'))
  assert.ok(protocol.trace.includes('crates/ark-provider/src/service/entry_config.rs'))
  assert.ok(protocol.trace.includes('crates/ark-llm/src/provider/route.rs'))
  assert.ok(event.trace.includes('crates/ark-store/src/domain/items.rs'))
  assert.ok(event.trace.includes('web/src/features/code-session/state/items-reducer.ts'))
  assert.ok(event.verify.includes('npm --prefix web run typecheck'))
})

test('root manifests, CI, generated bindings, and narrow paths get explicit guidance', () => {
  const { changes } = report(root, 'Cargo.toml', 'Cargo.lock', 'scripts/verify.ps1', '.github/workflows/verify.yml',
    './web/src/generated/ThreadId.ts', 'crates/ark-store/src/lib.rs', 'apps/ark-desktop/src-tauri/src/main.rs')
  for (const change of changes.slice(0, 4)) assert.ok(change.verify.includes('node scripts/check-change-impact.mjs'))
  assert.equal(changes[4].owner, 'ark-contract')
  assert.ok(changes[4].verify.some(command => command.includes('ts_export')))
  assert.match(changes[4].note, /generated|生成/)
  assert.equal(changes[5].workspace, true)
  assert.equal(changes[6].owner, 'ark-desktop')
})

test('a path outside the matrix never silently passes', () => {
  const result = run(root, '--json', 'crates/ark-toolbox/src/lib.rs')
  assert.notEqual(result.status, 0)
  assert.match(result.stdout, /ark-toolbox/)
  assert.ok(JSON.parse(result.stdout).errors.length)
})

// A real Cargo workspace with a wildcard member list, renamed packages and
// platform-only declarations. Every mutation is confined to a unique directory.
function fixture(t) {
  const parent = join(root, '.tmp')
  mkdirSync(parent, { recursive: true })
  const dir = mkdtempSync(join(parent, 'impact-'))
  t.after(() => {
    assert.equal(dirname(dir), parent)
    rmSync(dir, { recursive: true, force: true })
  })
  function write(path, content) {
    mkdirSync(dirname(join(dir, path)), { recursive: true })
    writeFileSync(join(dir, path), content)
  }
  write('Cargo.toml', '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n')
  const areas = []
  const names = ['ark-agent', 'ark-ports', 'ark-contract', 'ark-common']
  for (const name of [...names, 'web']) {
    const base = name === 'web' ? 'web/' : 'crates/' + name + '/'
    const doc = 'docs/modules/' + name + '.md'
    write(doc, '# ' + name)
    write(base + 'src/lib.rs', '')
    areas.push({ id: name, paths: [base], design: [doc], verify: ['check ' + name] })
    if (name !== 'web') {
      const deps = name !== 'ark-agent' ? '' : `
[target.'cfg(unix)'.dependencies]
boundary = { package = "ark-ports", path = "../ark-ports" }
[dev-dependencies]
ark-contract = { path = "../ark-contract" }
[build-dependencies]
ark-common = { path = "../ark-common" }`
      write(base + 'Cargo.toml', '[package]\nversion = "0.1.0"\nedition = "2021"\nname = "' + name + '"\n' + deps)
    }
  }
  write('docs/modules/README.md', areas.map(area => '[' + area.id + '](' + area.id + '.md)').join('\n'))
  write('scripts/dependency-policy.json', JSON.stringify({
    'ark-agent': ['ark-ports'], 'ark-ports': [], 'ark-contract': [], 'ark-common': []
  }))
  for (const file of ['check-change-impact.mjs', 'change-impact.mjs']) {
    const src = join(root, 'scripts', file)
    if (existsSync(src)) copyFileSync(src, join(dir, 'scripts', file))
  }
  const workspace = { when: 'integration', command: 'cargo test --workspace' }
  const save = () => write('scripts/change-impact.json', JSON.stringify({ areas, scenarios: [], workspace }))
  save()
  return { dir, areas, save }
}

test('Cargo metadata preserves renamed, target-specific, dev and build edges separately', t => {
  const { dir } = fixture(t)
  const { members, changes } = report(dir, 'crates/ark-ports/src/lib.rs')
  const agent = members.find(member => member.name === 'ark-agent')
  assert.deepEqual(agent.normal, ['ark-ports'])
  assert.deepEqual(agent.dev, ['ark-contract'])
  assert.deepEqual(agent.build, ['ark-common'])
  assert.deepEqual(changes[0].callers, ['ark-agent'])
})

for (const [problem, mutate, message] of [
  ['missing area', areas => areas.shift(), /ark-agent/],
  ['same-prefix directory', areas => { areas[0].paths = ['crates/ark-agent-extra/'] }, /ark-agent/],
  ['file rule claiming a whole directory', areas => { areas[0].paths = ['crates/ark-agent'] }, /ark-agent/],
  ['missing design reference', areas => { areas[0].design = [] }, /design/i],
  ['missing document', areas => { areas[0].design = ['docs/modules/missing.md'] }, /missing.md/],
  ['empty command', areas => { areas[0].verify = ['  '] }, /verif/i],
  ['missing Web', areas => areas.pop(), /web/i]
]) {
  test('rejects ' + problem, t => {
    const { dir, areas, save } = fixture(t)
    mutate(areas)
    save()
    const result = run(dir)
    assert.notEqual(result.status, 0)
    assert.match(result.stderr, message)
  })
}

test('a missing entry point cannot survive a scenario rename', t => {
  const { dir } = fixture(t)
  const path = join(dir, 'scripts/change-impact.json')
  const matrix = JSON.parse(readFileSync(path, 'utf8'))
  matrix.scenarios.push({ ...matrix.areas[0], trace: ['crates/ark-agent/src/gone.rs'] })
  writeFileSync(path, JSON.stringify(matrix))
  const result = run(dir)
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /gone.rs/)
})

test('the shared core gate runs completeness checks before the workspace build', () => {
  const verify = readFileSync(join(root, 'scripts/verify.ps1'), 'utf8')
  const core = verify.split('function Invoke-CoreChecks')[1].split('function Invoke-WebChecks')[0]
  const build = core.indexOf("'check', '--workspace'")
  for (const check of ['check-change-impact.mjs', 'change-impact.test.mjs', 'dependency_direction']) {
    assert.ok(core.indexOf(check) >= 0 && core.indexOf(check) < build, check)
  }
  const workflow = readFileSync(join(root, '.github/workflows/verify.yml'), 'utf8')
  assert.match(workflow, /scripts\/verify.ps1 -Scope core/)
})
