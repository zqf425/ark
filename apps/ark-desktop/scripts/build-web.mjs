import { spawnSync } from 'node:child_process'
import { webRoot, webBuildEnv } from './prepare-release.mjs'

const npmCommand = process.platform === 'win32' ? (process.env.ComSpec ?? 'cmd.exe') : 'npm'
const npmArgs = process.platform === 'win32' ? ['/d', '/s', '/c', 'npm run build'] : ['run', 'build']
const result = spawnSync(npmCommand, npmArgs, {
  cwd: webRoot,
  env: webBuildEnv,
  stdio: 'inherit'
})

if (result.status !== 0) process.exit(result.status ?? 1)
