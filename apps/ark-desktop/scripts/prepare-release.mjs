import { spawn } from 'node:child_process'
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync
} from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const scripts = dirname(fileURLToPath(import.meta.url))
export const webRoot = resolve(scripts, '../../../web')
export const webBuildEnv = { ...process.env, VITE_ARK_BASE_URL: 'http://127.0.0.1:18791' }

// Build into a fresh directory so Vite still discovers every input (including
// environment and public files). Keep Cargo's include_bytes! mtimes on hits.
function identical(left, right) {
  if (!existsSync(right) || !lstatSync(right).isDirectory()) return false
  const files = readdirSync(left, { withFileTypes: true })
  const previous = new Set(readdirSync(right))
  if (files.length !== previous.size) return false
  return files.every((entry) => {
    if (!previous.has(entry.name)) return false
    const a = join(left, entry.name)
    const b = join(right, entry.name)
    if (entry.isDirectory()) return identical(a, b)
    return existsSync(b) && lstatSync(b).isFile() && readFileSync(a).equals(readFileSync(b))
  })
}

export function publishWeb(staged, dist) {
  if (identical(staged, dist)) return
  rmSync(dist, { recursive: true, force: true })
  renameSync(staged, dist)
}

export async function runTasks(tasks) {
  // On failure wait for sibling writers before cleaning the staging directory.
  const results = await Promise.allSettled(tasks.map(([command, args, env]) => new Promise((done, fail) => {
    const child = spawn(command, args, { cwd: webRoot, stdio: 'inherit', env })
    child.once('error', fail)
    child.once('close', (code, signal) => {
      if (code === 0) done()
      else fail(new Error(args[0] + ' failed with ' + (signal ?? code)))
    })
  })))
  const failure = results.find((result) => result.status === 'rejected')
  if (failure) throw failure.reason
}

async function prepare() {
  const cache = join(webRoot, '.tmp')
  mkdirSync(cache, { recursive: true })
  // Match dist's directory depth so source maps keep their relative paths.
  const staged = mkdtempSync(join(webRoot, '.desktop-dist-'))
  try {
    await runTasks([
      [process.execPath, [join(scripts, 'prepare-sidecar.mjs'), join(scripts, 'release-profile.toml')]],
      [process.execPath, ['node_modules/typescript/bin/tsc', '--noEmit', '--incremental',
        '--tsBuildInfoFile', join(cache, 'desktop.tsbuildinfo')]],
      [process.execPath, ['node_modules/vite/bin/vite.js', 'build', '--outDir', staged], webBuildEnv]
    ])
    publishWeb(staged, join(webRoot, 'dist'))
  } finally {
    rmSync(staged, { recursive: true, force: true })
  }
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await prepare()
}
