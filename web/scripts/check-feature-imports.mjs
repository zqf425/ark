import { posix } from 'node:path'
import ts from 'typescript'

function typeOnly(node) {
  const clause = node.importClause
  const bindings = clause?.namedBindings ?? node.exportClause
  return Boolean(node.isTypeOnly || clause?.isTypeOnly ||
    (!clause?.name && bindings?.elements?.length && bindings.elements.every((e) => e.isTypeOnly)))
}

function inspectSpecifiers(file, source, collect) {
  const ast = ts.createSourceFile(file, source, ts.ScriptTarget.Latest)
  function visit(node) {
    if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) {
      collect(node.moduleSpecifier?.text, typeOnly(node))
    } else if (ts.isImportTypeNode(node)) {
      collect(node.argument.literal?.text, true)
    } else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) {
      collect(node.arguments[0]?.text, false)
    }
    ts.forEachChild(node, visit)
  }
  visit(ast)
}

function reportCycles(graph, violations) {
  const done = new Set()
  const path = []
  function visit(name) {
    const index = path.indexOf(name)
    if (index >= 0) {
      const detail = [...path.slice(index), name].join(' -> ')
      violations.push({ rule: 'feature-cycle', file: 'src/features', detail })
      return
    }
    if (done.has(name)) return
    path.push(name)
    for (const next of graph.get(name) ?? []) visit(next)
    path.pop()
    done.add(name)
  }
  for (const name of graph.keys()) visit(name)
}

/** Inspect local production TS imports. Count each cross-feature file pair once, preferring value edges. */
export function inspectFeatureImports(sources) {
  const violations = []
  const graph = new Map()
  const pairs = new Map()
  for (const [file, source] of sources) {
    if (!/\.tsx?$/.test(file) || /\.(test|spec)\.|\/(generated|testing|tests?|__tests__)\//.test(file)) continue
    const origin = /^src\/features\/([^/]+)\//.exec(file)?.[1]
    inspectSpecifiers(file, source, (specifier, isType) => {
      if (!specifier?.startsWith('.') || specifier.endsWith('.css')) return
      const target = posix.join(posix.dirname(file), specifier).replace(/\.[jt]sx?$/, '')
      const [, feature, entry] = /^src\/features\/([^/]+)(?:\/(.*))?$/.exec(target) ?? []
      if (!feature || feature === origin) return
      if (file.startsWith('src/shared/')) {
        violations.push({ rule: 'shared-no-feature', file, detail: specifier })
      } else if (entry && entry !== 'index') {
        violations.push({ rule: 'feature-public-api', file, detail: specifier })
      }
      if (!origin) return
      const key = file + ' -> ' + target.replace(/\/index$/, '')
      if (!pairs.has(key) || !isType) pairs.set(key, isType)
      if (isType) return
      if (!graph.has(origin)) graph.set(origin, new Set())
      graph.get(origin).add(feature)
    })
  }
  reportCycles(graph, violations)
  const types = [...pairs.values()].filter(Boolean).length
  return { violations, runtime: pairs.size - types, types }
}
