import { test } from 'vitest'
import assert from 'node:assert/strict'
import { inspectFeatureImports } from './check-feature-imports.mjs'

test('tracks type-only and value edges separately and rejects deep access', () => {
  const graph = inspectFeatureImports(new Map([
    ['src/features/a/index.ts', "export { x } from '../b'"],
    ['src/features/b/index.ts', "import { type X } from '../a'"],
    ['src/features/c/index.ts', "import type { X } from '../a/state/private'"],
    ['src/features/a/state/private.ts', 'export type X = string']
  ]))
  assert.equal(graph.runtime, 1)
  assert.equal(graph.types, 2)
  assert.deepEqual(graph.violations.map((v) => v.rule), ['feature-public-api'])
})

test('detects domain cycles through re-exports and dynamic imports and forbids shared reverse edges', () => {
  const graph = inspectFeatureImports(new Map([
    ['src/features/a/index.ts', "export * from '../b'"],
    ['src/features/b/index.ts', "const later = () => import('../c')"],
    ['src/features/c/index.ts', "import '../a'"],
    ['src/shared/reverse.ts', "import { x } from '../features/b'"],
    ['src/App.tsx', "import { x } from './features/a/components/A'"]
  ]))
  assert.deepEqual(graph.violations.map((v) => v.rule).sort(),
    ['feature-cycle', 'feature-public-api', 'shared-no-feature'])
})
