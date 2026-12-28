import { execFileSync, spawnSync } from 'node:child_process'
import {
  copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync, writeFileSync
} from 'node:fs'
import { basename, dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const desktop = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const root = resolve(desktop, '../..')

function validVersion(version) {
  if (typeof version !== 'string') return false
  const parts = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([\da-z-]+(?:\.[\da-z-]+)*))?(?:\+[\da-z-]+(?:\.[\da-z-]+)*)?$/i.exec(version)
  return parts && !parts[4]?.split('.').some((part) => /^0\d+$/.test(part))
}

// Tauri reads its configuration before beforeBuildCommand, so sync before launching the CLI.
export function syncVersion(repository) {
  const read = (path) => readFileSync(join(repository, path), 'utf8')
  const { version } = JSON.parse(read('package.json'))
  if (!validVersion(version)) throw new Error('Invalid version in root package.json')

  const cargo = read('Cargo.toml')
  const field = /(^\[workspace\.package\]\s+version\s*=\s*)"[^"]+"/m
  if (!field.test(cargo)) throw new Error('Missing workspace.package.version in Cargo.toml')
  const updates = new Map()
  const next = cargo.replace(field, `$1"${version}"`)
  if (cargo !== next) updates.set('Cargo.toml', next)

  const paths = ['apps/ark-desktop/src-tauri/tauri.conf.json']
  for (const dir of ['apps/ark-desktop', 'web']) {
    paths.push(dir + '/package.json', dir + '/package-lock.json')
  }
  if (existsSync(join(repository, 'package-lock.json'))) paths.push('package-lock.json')
  for (const path of paths) {
    const original = read(path)
    const data = JSON.parse(original)
    const record = data.packages?.[''] ?? data
    if (data.version === version && record.version === version) continue
    data.version = record.version = version
    const eol = original.includes('\r\n') ? '\r\n' : '\n'
    updates.set(path, JSON.stringify(data, null, 2).replaceAll('\n', eol) + eol)
  }
  for (const [path, content] of updates) writeFileSync(join(repository, path), content)
  return version
}

// Old versions and previous builds of this same version may coexist in Cargo's cache.
export function snapshotInstallers(targetDir) {
  const files = new Map()
  if (!existsSync(targetDir)) return files
  // Cargo's build.target can come from a per-machine config outside the repo.
  const triples = readdirSync(targetDir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name.includes('-windows-'))
    .map((entry) => entry.name)
  for (const triple of ['', ...triples]) {
    const folder = join(targetDir, triple, 'release', 'bundle', 'nsis')
    if (!existsSync(folder)) continue
    for (const name of readdirSync(folder)) {
      if (!name.endsWith('-setup.exe')) continue
      const path = join(folder, name)
      const stat = statSync(path, { bigint: true })
      if (stat.isFile()) files.set(path, `${stat.ino}:${stat.size}:${stat.mtimeNs}`)
    }
  }
  return files
}

function fileVersion(file) {
  return execFileSync('powershell.exe', [
    '-NoProfile', '-NonInteractive', '-Command',
    '[Diagnostics.FileVersionInfo]::GetVersionInfo($env:ARK_INSTALLER).ProductVersion'
  ], { encoding: 'utf8', windowsHide: true, env: { ...process.env, ARK_INSTALLER: file } }).trim()
}

export function archiveInstaller(targetDir, releases, version, before, getVersion = fileVersion) {
  const changed = [...snapshotInstallers(targetDir)].filter(([path, stamp]) =>
    basename(path).startsWith(`ark_${version}_`) && stamp !== before.get(path))
  if (changed.length !== 1) throw new Error(`Expected one new ark ${version} installer in ${targetDir}`)
  const [[source]] = changed
  mkdirSync(releases, { recursive: true })
  const destination = join(releases, basename(source))
  const temp = `${destination}.${process.pid}.tmp`
  try {
    copyFileSync(source, temp)
    const actual = getVersion(temp)
    if (actual !== version) throw new Error(`Installer version ${actual} does not match ${version}`)
    renameSync(temp, destination)
  } finally {
    rmSync(temp, { force: true })
  }
  return destination
}

// The Windows shell starts arkd next to its executable. Only the installer
// needs externalBin, otherwise tauri-build tracks every backend edit.
export function releaseCommands(args, platform = process.platform) {
  const config = ['--config', 'src-tauri/tauri.release.conf.json']
  const common = ['-t', '--target', '-b', '--bundles', '--ci', '-v', '--verbose']
  const split = platform === 'win32' && args.every((arg) =>
    !arg.startsWith('-') || common.includes(arg.split('=')[0]))
  if (!split) return [['build', ...config, ...args]]

  const prepare = JSON.stringify({ build: { beforeBuildCommand: 'node scripts/prepare-release.mjs' } })
  const profile = join(desktop, 'scripts', 'release-profile.toml')
  return [
    ['build', '--config', prepare, ...args, '--no-bundle', '--', '--config', profile],
    ['bundle', ...config, ...args]
  ]
}

function build(args) {
  const version = syncVersion(root)
  const metadata = execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
    cwd: root, encoding: 'utf8'
  })
  // Resolve Cargo config and relative CARGO_TARGET_DIR once for all three working directories.
  const { target_directory: targetDir } = JSON.parse(metadata)
  const flag = args.findIndex((arg) => arg === '--target' || arg === '-t')
  const target = (flag >= 0 ? args[flag + 1] : args.find((arg) => arg.startsWith('--target='))?.slice(9))
    || process.env.CARGO_BUILD_TARGET || ''
  const before = snapshotInstallers(targetDir)
  const env = { ...process.env, CARGO_TARGET_DIR: targetDir }
  if (target) env.CARGO_BUILD_TARGET = target
  const cli = join(desktop, 'node_modules', '@tauri-apps', 'cli', 'tauri.js')
  for (const command of releaseCommands(args)) {
    const result = spawnSync(process.execPath, [cli, ...command], { cwd: desktop, env, stdio: 'inherit' })
    if (result.error) throw result.error
    if (result.status !== 0) process.exit(result.status ?? 1)
  }
  const options = args.flatMap((arg) => arg.split(/[=,]/))
  const customBundles = options.includes('--bundles') || options.includes('-b')
  const skip = options.some((arg) => ['--no-bundle', '--debug', '-d', '--help', '-h'].includes(arg))
  if (process.platform === 'win32' && !skip && (!customBundles || options.includes('nsis') || options.includes('all'))) {
    const file = archiveInstaller(targetDir, join(root, 'releases'), version, before)
    console.log(`[ark] Installer verified and archived at ${file}`)
  }
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  build(process.argv.slice(2))
}
