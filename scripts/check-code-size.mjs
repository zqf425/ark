/**
 * Run from any directory. --changed compares the worktree (including new
 * files) to HEAD. --staged inspects index blobs so a partial add is respected.
 */
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { fileKind, inspectSize, reportSize } from './code-size.mjs'

const root = fileURLToPath(new URL('../', import.meta.url))
const { values } = parseArgs({
  options: {
    changed: { type: 'boolean' },
    staged: { type: 'boolean' },
    rust: { type: 'boolean' }
  }
})
if (values.changed && values.staged) throw new Error('Choose either --changed or --staged.')
const roots = values.rust ? ['crates', 'apps'] : ['crates', 'apps', 'web/src']

function* walk(path) {
  for (const entry of readdirSync(join(root, path), { withFileTypes: true })) {
    const name = path + '/' + entry.name
    if (entry.isDirectory()) {
      if (!['node_modules', 'dist', 'target', '.tmp', '.git'].includes(entry.name)) yield* walk(name)
    } else if (entry.isFile() && fileKind(name)) yield name
  }
}

function git(...args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 })
}

function changedFiles() {
  const index = values.staged ? ['--cached'] : []
  const names = git('diff', ...index, 'HEAD', '--name-only', '-z', '--no-renames', '--diff-filter=ACMRT', '--', ...roots)
  const extra = values.staged ? '' : git('ls-files', '-z', '--others', '--exclude-standard', '--', ...roots)
  return new Set((names + extra).split('\0').filter(fileKind))
}

function checkFiles() {
  const partial = values.changed || values.staged
  const files = partial ? changedFiles() : roots.flatMap(dir => [...walk(dir)])
  const tracked = partial && new Set(git('ls-tree', '-r', '--name-only', '-z', 'HEAD', '--', ...roots).split('\0'))
  const rows = []
  let count = 0
  for (const file of files) {
    const path = join(root, file)
    if (!values.staged && !existsSync(path)) continue
    const source = values.staged ? git('show', ':' + file) : readFileSync(path, 'utf8')
    const previous = partial ? (tracked.has(file) ? git('show', 'HEAD:' + file) : '') : undefined
    rows.push(...inspectSize(file, source, previous))
    if (file.endsWith('.rs') && /^\s*pub\s+use\s+(?:[\w:]+::)?\*\s*;/m.test(source)) {
      rows.push({ level: 'error', file, rule: 'no-glob-reexport', detail: '禁止 glob re-export' })
    }
    count++
  }
  const failed = reportSize(rows)
  console.log('[code-size] ' + count + ' files, ' + rows.filter(r => r.level === 'warn').length +
    ' warnings, ' + rows.filter(r => r.level === 'error').length + ' errors')
  if (failed) process.exitCode = 1
}

checkFiles()
