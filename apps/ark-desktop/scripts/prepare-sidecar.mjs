import { execFileSync, spawnSync } from 'node:child_process'
import { copyFileSync, mkdirSync, realpathSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const desktopRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const repositoryRoot = resolve(desktopRoot, '..', '..')

// Cargo resolves target-dir and build.target from several configuration layers.
// Use its artifact record even on a cache hit so an old default build cannot leak in.
export function sidecarArtifact(output) {
  for (const line of output.trim().split('\n')) {
    if (!line) continue
    const artifact = JSON.parse(line)
    if (artifact.reason === 'compiler-artifact' && artifact.target.name === 'arkd' && artifact.executable) {
      return artifact.executable
    }
  }
  throw new Error('Cargo did not report an arkd executable')
}

function prepareSidecar(profile) {
  const extension = process.platform === 'win32' ? '.exe' : ''
  const target = process.env.TAURI_ENV_TARGET_TRIPLE || process.env.CARGO_BUILD_TARGET
  const targetTriple = target || execFileSync('rustc', ['--print', 'host-tuple'], { encoding: 'utf8' }).trim()
  const destination = resolve(desktopRoot, 'src-tauri', 'binaries', `arkd-${targetTriple}${extension}`)
  const cargoCommand = process.platform === 'win32' ? 'cargo.exe' : 'cargo'

  const args = ['build', '--release', '--package', 'arkd', '--message-format=json-render-diagnostics']
  if (profile) args.push('--config', profile)
  const build = spawnSync(cargoCommand, args, {
    cwd: repositoryRoot,
    stdio: ['inherit', 'pipe', 'inherit'],
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024
  })
  if (build.error) throw build.error
  if (build.status !== 0) process.exit(build.status ?? 1)
  const source = sidecarArtifact(build.stdout)

  mkdirSync(dirname(destination), { recursive: true })
  copyFileSync(source, destination)
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  prepareSidecar(process.argv[2])
}
