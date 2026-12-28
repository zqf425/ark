import assert from 'node:assert/strict'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { releaseCommands } from './release.mjs'

function fixture(t, version = '1.2.3') {
  const root = mkdtempSync(join(tmpdir(), 'ark-release-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const write = (path, source) => {
    mkdirSync(dirname(join(root, path)), { recursive: true })
    writeFileSync(join(root, path), source)
  }
  write('package.json', JSON.stringify({ version }))
  for (const dir of ['web', 'apps/ark-desktop']) {
    write(dir + '/package.json', '{"version":"0.1.0"}')
    write(dir + '/package-lock.json', '{"version":"0.1.0","packages":{"":{"version":"0.1.0"},"dep":{"version":"0.1.0"}}}')
  }
  write('apps/ark-desktop/src-tauri/tauri.conf.json', '{"version":"0.1.0"}')
  write('Cargo.toml', '[workspace.package]\r\nversion = "0.1.0"\r\n[dependencies]\r\nversion = "7"\r\n')
  return { root, write, read: (path) => readFileSync(join(root, path), 'utf8') }
}

test('release sync takes only the root version and preserves dependency versions', async (t) => {
  const { root, read } = fixture(t)
  const { syncVersion } = await import('./release.mjs')
  assert.equal(syncVersion(root), '1.2.3')
  for (const dir of ['web', 'apps/ark-desktop']) {
    assert.equal(JSON.parse(read(dir + '/package.json')).version, '1.2.3')
    const lock = JSON.parse(read(dir + '/package-lock.json'))
    assert.equal(lock.version, '1.2.3')
    assert.equal(lock.packages[''].version, '1.2.3')
    assert.equal(lock.packages.dep.version, '0.1.0')
  }
  assert.equal(JSON.parse(read('apps/ark-desktop/src-tauri/tauri.conf.json')).version, '1.2.3')
  assert.equal(read('Cargo.toml'), '[workspace.package]\r\nversion = "1.2.3"\r\n[dependencies]\r\nversion = "7"\r\n')
})

test('rejects an invalid release before rewriting manifests', async (t) => {
  const { syncVersion } = await import('./release.mjs')
  for (const version of ['../invalid', '1.2.3-..', '1.2.3-01', '1.2.3-abc_def']) {
    const { root, read } = fixture(t, version)
    assert.throws(() => syncVersion(root), /version/i)
    assert.equal(JSON.parse(read('web/package.json')).version, '0.1.0')
  }
})

test('archives only the newly built installer and keeps old releases on failure', async (t) => {
  const { root, write, read } = fixture(t)
  const { snapshotInstallers, archiveInstaller } = await import('./release.mjs')
  const folder = join(root, 'custom target')
  const releases = join(root, 'releases')
  const name = 'ark_1.2.3_x64-setup.exe'
  write('releases/' + name, 'previous release')
  write('custom target/release/bundle/nsis/' + name, 'stale bundle')
  const before = snapshotInstallers(folder)
  const archive = (version) => archiveInstaller(folder, releases, '1.2.3', before, () => version)
  assert.throws(() => archive('1.2.3'), /installer/i)
  write('custom target/release/bundle/nsis/ark_0.1.0_x64-setup.exe', 'wrong name')
  assert.throws(() => archive('1.2.3'), /installer/i)
  assert.equal(existsSync(join(releases, 'ark_0.1.0_x64-setup.exe')), false)
  write('custom target/release/bundle/nsis/' + name, 'new bundle')
  assert.throws(() => archive('0.1.0'), /version/i)
  assert.equal(read('releases/' + name), 'previous release')
  assert.equal(archive('1.2.3'), join(releases, name))
  assert.equal(read('releases/' + name), 'new bundle')
})

test('Cargo build.target can put the new bundle under a target triple', async (t) => {
  const { root, write, read } = fixture(t)
  const { snapshotInstallers, archiveInstaller } = await import('./release.mjs')
  const target = join(root, 'target')
  const before = snapshotInstallers(target)
  const name = 'ark_1.2.3_x64-setup.exe'
  write('target/x86_64-pc-windows-gnu/release/bundle/nsis/' + name, 'installer')
  archiveInstaller(target, join(root, 'releases'), '1.2.3', before, () => '1.2.3')
  assert.equal(read('releases/' + name), 'installer')
})

const desktop = fileURLToPath(new URL('../', import.meta.url))

test('Windows compiles without a sidecar dependency and bundles with the real release config', () => {
  const flags = ['--target', 'x86_64-pc-windows-gnu', '--bundles', 'nsis']
  const [build, bundle] = releaseCommands(flags, 'win32')
  assert.equal(build[0], 'build')
  assert.ok(build.includes('--no-bundle'))
  assert.ok(build.includes('--'))
  assert.ok(build.at(-1).endsWith('release-profile.toml'))
  assert.ok(!build.includes('src-tauri/tauri.release.conf.json'))
  assert.deepEqual(bundle, ['bundle', '--config', 'src-tauri/tauri.release.conf.json', ...flags])
  const config = JSON.parse(readFileSync(join(desktop, bundle[2]), 'utf8'))
  assert.equal(config.bundle.windows.nsis.compression, 'zlib')
  assert.equal(config.bundle.windows.nsis.installerHooks, 'nsis/installer-hooks.nsh')
  assert.deepEqual(config.bundle.externalBin, ['binaries/arkd'])
})

test('custom runners, no-bundle, debug and other platforms retain the original CLI path', () => {
  for (const [platform, args] of [
    ['win32', ['--no-bundle']],
    ['win32', ['-d']],
    ['darwin', []],
    ['win32', ['--runner', 'cargo']],
    ['win32', ['--', '--locked']],
    ['win32', ['--config', 'custom.json']]
  ]) {
    assert.deepEqual(releaseCommands(args, platform), [
      ['build', '--config', 'src-tauri/tauri.release.conf.json', ...args]
    ])
  }
})

test('unchanged Web output keeps Cargo input timestamps and missing or changed files are replaced', async (t) => {
  const { publishWeb } = await import('./prepare-release.mjs')
  const dir = mkdtempSync(join(tmpdir(), 'ark-dist-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const dist = join(dir, 'dist')
  const index = join(dist, 'index.html')
  const file = join(dist, 'assets', 'app.js')
  function publish(value) {
    const staged = mkdtempSync(join(dir, 'stage-'))
    mkdirSync(join(staged, 'assets'))
    writeFileSync(join(staged, 'index.html'), 'index')
    writeFileSync(join(staged, 'assets', 'app.js'), value)
    publishWeb(staged, dist)
  }
  publish('one')
  utimesSync(index, 1000, 1000)
  publish('one')
  assert.equal(statSync(index).mtimeMs, 1000000)
  publish('two')
  assert.equal(readFileSync(file, 'utf8'), 'two')
  rmSync(file)
  writeFileSync(join(dirname(file), 'old.js'), 'old')
  publish('two')
  assert.equal(readFileSync(file, 'utf8'), 'two')
  assert.equal(existsSync(join(dirname(file), 'old.js')), false)
})

test('one failing task waits for sibling writers before returning the failure', async (t) => {
  const { runTasks } = await import('./prepare-release.mjs')
  const dir = mkdtempSync(join(tmpdir(), 'ark-prepare-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const marker = join(dir, 'complete')
  await assert.rejects(runTasks([
    [process.execPath, ['-e', 'process.exit(7)']],
    [process.execPath, ['-e', "setTimeout(() => require('fs').writeFileSync(process.argv[1], 'done'), 150)", marker]]
  ]), /7/)
  assert.equal(readFileSync(marker, 'utf8'), 'done')
})
