/**
 * Validate the impact matrix or explain specific paths.
 * node scripts/check-change-impact.mjs [--json] [path ...]
 */
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describeChanges, validateMatrix, workspaceMembers } from './change-impact.mjs'

const root = dirname(dirname(fileURLToPath(import.meta.url)))
const readJson = path => JSON.parse(readFileSync(join(root, 'scripts', path), 'utf8'))
const args = process.argv.slice(2)
const json = args.includes('--json')
const paths = args.filter(arg => arg !== '--json').map(path =>
  relative(root, resolve(root, path.replaceAll('\\', '/'))).replaceAll('\\', '/'))

function check() {
  const matrix = readJson('change-impact.json')
  const policy = readJson('dependency-policy.json')
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
    cwd: root, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024
  }))
  const members = workspaceMembers(metadata, policy)
  const errors = validateMatrix(root, matrix, members)
  const changes = errors.length ? [] : describeChanges(matrix, members, paths, errors)
  return { errors, members, changes, workspace: matrix.workspace }
}

function printReport({ errors, members, changes, workspace }) {
  if (errors.length) {
    console.error('[change-impact] failed:\n  - ' + errors.join('\n  - '))
  } else {
    console.log('[change-impact] OK: ' + members.length + ' workspace members and Web covered')
  }
  for (const change of changes) {
    console.log('\n' + change.path + ' -> ' + change.owner)
    if (change.note) console.log('  ' + change.note)
    const member = members.find(member => member.name === change.owner)
    if (member) {
      for (const key of ['normal', 'dev', 'build', 'allowed']) {
        console.log('  ' + key + ': ' + (member[key].join(', ') || '-'))
      }
    }
    console.log('  Direct callers: ' + (change.callers.join(', ') || '-'))
    console.log('  Read: ' + change.design.join(', '))
    if (change.trace.length) console.log('  Trace: ' + change.trace.join(' -> '))
    console.log('  Verify:\n    ' + change.verify.join('\n    '))
    if (change.workspace) console.log('  Workspace check required')
  }
  if (changes.length) console.log('\n' + workspace.when + '\n  ' + workspace.command)
}

let report
try {
  report = check()
} catch (error) {
  report = { errors: [error.message], members: [], changes: [] }
}
if (json) console.log(JSON.stringify(report, null, 2))
else printReport(report)
if (report.errors.length) process.exitCode = 1
