// All paths passed to the checker are repository-relative. Generated files are
// excluded here only; web's independent contract and API checks still run.
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'

const policy = JSON.parse(readFileSync(new URL('./code-size-policy.json', import.meta.url), 'utf8'))
const shortestFunctionLimit = Math.min(...Object.values(policy.functions).map(rule => rule.warning ?? rule.maximum))
const requireWeb = createRequire(new URL('../web/package.json', import.meta.url))

export function countLines(source) {
  if (!source) return 0
  const ends = source.match(/\r\n?|\n/g)?.length ?? 0
  return ends + (source.endsWith('\n') || source.endsWith('\r') ? 0 : 1)
}

export function fileKind(path) {
  const file = path.replaceAll('\\', '/')
  if (/^web\/src\/generated\/|^apps\/ark-desktop\/src-tauri\/gen\//.test(file)) return null
  if (/^(crates|apps)\/.+\.rs$/.test(file)) {
    return /\/tests?\/|(?:\/|_)tests?\.rs$/.test(file) ? 'test' : 'rust'
  }
  if (!file.startsWith('web/src/')) return null
  if (file.endsWith('.css')) return 'css'
  if (!/\.tsx?$/.test(file)) return null
  if (/\/(?:__tests__|tests?)\/|\.(?:spec|test)\.tsx?$/.test(file)) return 'test'
  if (file.startsWith('web/src/shared/i18n/catalogs/')) return 'messages'
  return file.endsWith('.tsx') ? 'tsx' : 'ts'
}

// Use the compiler already installed by web. Parse only named implementations
// and test cases: a describe block is a suite, not a single test function.
function webFunctions(file, source, test) {
  const ts = requireWeb('typescript')
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true)
  const line = offset => tree.getLineAndCharacterOfPosition(offset).line + 1
  const found = []
  function includesJsx(node) {
    return ts.isJsxElement(node) || ts.isJsxFragment(node) || ts.isJsxSelfClosingElement(node)
      || (!ts.isFunctionLike(node) && ts.forEachChild(node, includesJsx))
  }
  function visit(node) {
    if (ts.isFunctionLike(node) && node.body) {
      const parent = node.parent
      const testCase = test && ts.isCallExpression(parent) && /^(it|test)(\.|$)/.test(parent.expression.getText(tree))
      const name = node.name?.getText(tree) ?? parent.name?.getText(tree)
        ?? (testCase ? parent.arguments[0]?.getText(tree) : null)
      if (name) {
        const start = line(node.getStart(tree))
        let kind = 'business'
        if (test) kind = 'test'
        else if (/^use[A-Z0-9]/.test(name)) kind = 'hook'
        else if (file.endsWith('.tsx') && /^[A-Z]/.test(name) && includesJsx(node.body)) kind = 'component'
        found.push({ name, kind, start, lines: line(node.end - 1) - start + 1 })
      }
    }
    ts.forEachChild(node, visit)
  }
  visit(tree)
  return found
}

// Recognize rustfmt function blocks. Mask fixtures and comments while
// preserving line breaks. A bodyless trait declaration ends at a semicolon.
function rustFunctions(source, test) {
  const literals = /(?:br|r)(#*)"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"|'(?:\\.|[^'\\\r\n])'|\/\/[^\r\n]*|\/\*[\s\S]*?\*\//g
  const lines = source.replace(literals, text => text.replace(/[^\r\n]/g, ' ')).split(/\r\n?|\n/)
  const found = []
  let depth = 0
  let testDepth = null
  let testAttribute = false
  let pending
  for (const [index, line] of lines.entries()) {
    const value = line.trim()
    if (!value) continue
    if (value.startsWith('#[')) {
      if (/^#\[(?:cfg\(test\)|(?:tokio::)?test\b)/.test(value)) testAttribute = true
      continue
    }
    if (testAttribute && /^(?:pub(?:\([^)]*\))? )?mod \w+ \{/.test(value)) testDepth = depth + 1
    const match = /^(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe|extern)\s+)*fn\s+(\w+)\b/.exec(value)
    if (!pending && match) {
      const kind = test || testDepth !== null || testAttribute ? 'test' : 'business'
      pending = { name: match[1], kind, start: index + 1, depth }
    }
    testAttribute = false
    for (const token of value.match(/[{};]/g) ?? []) {
      if (token === '{') depth++
      if (token === '}') depth--
      if (testDepth !== null && depth < testDepth) testDepth = null
      if (pending && depth === pending.depth) {
        if (token === '}') found.push({ ...pending, lines: index + 2 - pending.start })
        pending = undefined
      }
    }
  }
  return found
}

function functions(file, kind, source) {
  if (kind === 'messages' || kind === 'css') return []
  return file.endsWith('.rs') ? rustFunctions(source, kind === 'test') : webFunctions(file, source, kind === 'test')
}

function finding(rule, label, lines, limits, previous = 0) {
  const threshold = limits.warning ?? limits.maximum
  if (lines <= threshold) return []
  const level = limits.maximum && lines > limits.maximum && lines > previous ? 'error' : 'warn'
  const limit = (limits.warning ? ' / 预警 ' + threshold : '') + (limits.maximum ? ' / 上限 ' + limits.maximum : '')
  return [{ rule, file: label, level, detail: lines + ' 行' + limit }]
}

// In a full scan, report long functions for review. Incremental scans also
// reject new or growing business functions/hooks beyond their limits.
export function inspectSize(file, source, previous) {
  const kind = fileKind(file)
  if (!kind) return []
  const lines = countLines(source)
  const rows = finding('max-lines', file, lines, policy.files[kind], countLines(previous))
  if (lines <= shortestFunctionLimit) return rows
  const long = functions(file, kind, source).filter(fn => {
    const limits = policy.functions[fn.kind]
    return fn.lines > (limits.warning ?? limits.maximum)
  })
  if (!long.length) return rows
  const before = new Map()
  if (previous) {
    for (const fn of functions(file, kind, previous)) before.set(fn.name, fn.lines)
  }
  for (const fn of long) {
    const label = file + ':' + fn.start + ' ' + fn.name + ' (' + fn.kind + ')'
    const baseline = previous === undefined ? Infinity : before.get(fn.name) ?? 0
    rows.push(...finding('function-lines', label, fn.lines, policy.functions[fn.kind], baseline))
  }
  return rows
}

export function reportSize(rows) {
  for (const { level, rule, file, detail } of rows) {
    const emit = level === 'warn' ? console.warn : console.error
    emit('[' + level.toUpperCase() + '] [' + rule + '] ' + file + ' — ' + detail)
  }
  return rows.some(row => row.level === 'error')
}
