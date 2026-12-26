import test from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import * as fs from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'

import { fileKind, countLines, inspectSize } from './code-size.mjs'

const source = n => 'line\n'.repeat(n)
const inspect = (name, n, previous) => inspectSize(name, source(n), previous == null ? undefined : source(previous))

test('physical lines agree across LF, CRLF, a final newline and an empty file', () => {
  for (const [text, n] of [['', 0], ['hello', 1], ['hello\n', 1], ['hello\n\n', 2], ['\r\n', 1], ['a\r\nb\r\n', 2]]) {
    assert.equal(countLines(text), n)
  }
  assert.equal(countLines(source(1000)), 1000)
})

test('classify standalone tests before their language, and exempt only generated code', () => {
  for (const name of ['crates/foo/src/tests.rs', 'apps/arkd/src/x_tests.rs', 'crates/x/tests/api.rs',
    'crates/x/src/feature/test.rs', 'web/src/a.spec.tsx', 'web/src/tests/a.ts', 'web/src/a.test.ts']) {
    assert.equal(fileKind(name), 'test', name)
  }
  assert.equal(fileKind('crates/foo/src/contest.rs'), 'rust')
  assert.equal(fileKind('web/src/shared/i18n/preferences.ts'), 'ts')
  assert.equal(fileKind('web/src/shared/i18n/catalogs/messages.ts'), 'messages')
  assert.equal(fileKind('web/src/shared/i18n/catalogs/messages.test.ts'), 'test')
  assert.equal(fileKind('web/src/generated/index.ts'), null)
  assert.equal(fileKind('web/src/features/generated.ts'), 'ts')
  assert.equal(fileKind('web/src/app.tsx'), 'tsx')
  assert.equal(fileKind('apps/ark-desktop/src-tauri/gen/types.rs'), null)
})

test('thresholds are exclusive and warnings never block a valid file', () => {
  for (const [file, warn, hard] of [
    ['crates/a/src/app.rs', 800, 1000],
    ['web/src/page.tsx', 800, 1000],
    ['web/src/state.ts', 600, 1000],
    ['web/src/page.css', 1000, 1500],
    ['web/src/page.test.tsx', 1000, 1500],
    ['crates/a/tests/suite.rs', 1000, 1500]
  ]) {
    assert.deepEqual(inspect(file, warn), [])
    assert.equal(inspect(file, warn + 1)[0].level, 'warn')
    assert.equal(inspect(file, hard)[0].level, 'warn')
    assert.equal(inspect(file, hard + 1)[0].level, 'error')
  }
  assert.deepEqual(inspect('web/src/generated/Plan.ts', 5000), [])
  assert.equal(inspect('web/src/shared/i18n/catalogs/general.ts', 5000)[0].level, 'warn')
})

test('incremental checks reject new or growing violations, accept reductions', () => {
  const path = 'crates/app/src/main.rs'
  assert.equal(inspect(path, 1010, 0)[0].level, 'error')
  assert.equal(inspect(path, 1010, 1009)[0].level, 'error')
  assert.equal(inspect(path, 1010, 1011)[0].level, 'warn')
  assert.equal(inspect(path, 1010, 1010)[0].level, 'warn')
})

test('typed functions, hooks, JSX components and test bodies use different thresholds', () => {
  const fn = (name, n, jsx = false) =>
    'function ' + name + '() {\n' + '  // line\n'.repeat(n - 2) + (jsx ? '  return <div/> }' : '}')
  const inspect = (name, n) => inspectSize('web/src/View.tsx', fn(name, n, name === 'View'), '')
  assert.equal(inspect('perform', 81)[0].level, 'error')
  assert.equal(inspect('usePending', 151)[0].level, 'error')
  assert.deepEqual(inspect('View', 300), [])
  assert.equal(inspect('View', 301)[0].level, 'warn')
  assert.equal(inspectSize('web/src/A.test.ts', fn('verify', 110), '')[0].level, 'warn')
  assert.equal(inspectSize('web/src/a.ts', fn('run', 81), fn('run', 83))[0].level, 'warn')
  const rust = 'pub(crate) async fn sample() {\n' + source(79) + '}'
  assert.equal(inspectSize('crates/x/src/main.rs', rust, '')[0].level, 'error')
  assert.equal(inspectSize('crates/x/src/main.rs', '#[cfg(test)]\nmod tests {\n' + rust + '\n}', '').length, 0)
})

test('staged mode checks the index, changed mode also finds untracked files and skips deletions', t => {
  const dir = fs.mkdtempSync(join(tmpdir(), 'ark-size-'))
  t.after(() => {
    assert.equal(dirname(dir), tmpdir())
    fs.rmSync(dir, { recursive: true, force: true })
  })
  const env = { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: '' }
  for (const key of ['GIT_DIR', 'GIT_INDEX_FILE', 'GIT_WORK_TREE', 'GIT_COMMON_DIR']) delete env[key]
  const git = (...args) => execFileSync('git', args, { cwd: dir, env, encoding: 'utf8' }).trim()
  const run = arg => spawnSync(process.execPath, ['scripts/check-code-size.mjs', arg], { cwd: dir, env, encoding: 'utf8' })
  for (const part of ['scripts', 'crates/p/src']) fs.mkdirSync(join(dir, part), { recursive: true })
  for (const name of ['code-size.mjs', 'check-code-size.mjs', 'code-size-policy.json']) {
    fs.copyFileSync(new URL(name, import.meta.url), join(dir, 'scripts', name))
  }
  git('init', '--quiet')
  const path = join(dir, 'crates/p/src/old file.rs')
  fs.writeFileSync(path, source(1010))
  git('add', 'crates')
  const tree = git('write-tree')
  const commit = git('-c', 'user.name=Fixture', '-c', 'user.email=test@example.invalid', 'commit-tree', tree, '-m', 'fixture')
  git('update-ref', 'HEAD', commit)
  fs.writeFileSync(path, source(1011))
  git('add', 'crates')
  fs.writeFileSync(path, source(1009))
  assert.equal(run('--changed').status, 0)
  const staged = run('--staged')
  assert.equal(staged.status, 1)
  assert.match(staged.stderr, /old file\.rs.*1011/)
  fs.unlinkSync(path)
  fs.writeFileSync(join(dir, 'crates/p/src/new.rs'), source(1001))
  const changed = run('--changed')
  assert.equal(changed.status, 1)
  assert.match(changed.stderr, /new\.rs.*1001/)
  assert.doesNotMatch(changed.stderr, /old file/)
  fs.writeFileSync(path, 'pub use tools::*;\n')
  const all = run('--changed')
  assert.match(all.stderr, /no-glob-reexport/)
  assert.match(all.stderr, /max-lines/)
})

test('ignore braces in Rust data, and skip bodyless methods', () => {
  const body = [
    'trait Api {', '    fn run(&self);', '}',
    'impl Api for App {', '    fn run(&self) {',
    '        let x = r##"foo } { }"##;', '        // }', ...Array(80).fill('        work();'),
    '    }', '}'
  ].join('\n')
  const result = inspectSize('crates/a/src/x.rs', body, '')
  assert.equal(result.length, 1)
  assert.match(result[0].file, /:5 run \(business\)/)
  assert.equal(result[0].level, 'error')
})

test('an uppercase utility has no component allowance without JSX', () => {
  const source = 'function ParseText() {\n' + '  work()\n'.repeat(80) + '}'
  assert.equal(inspectSize('web/src/page.tsx', source, '')[0].level, 'error')
})

test('generated paths are exempt while handwritten CRLF files still get warnings', () => {
  const files = ['web/src/generated/A.ts', 'apps/ark-desktop/src-tauri/gen/a.rs']
  for (const path of files) assert.deepEqual(inspectSize(path, source(1600)), [])
  assert.equal(inspectSize('web/src/View.tsx', source(1000).replaceAll('\n', '\r\n'))[0].level, 'warn')
})
