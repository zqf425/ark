import assert from 'node:assert/strict'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'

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
