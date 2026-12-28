import { readFileSync, statSync } from 'node:fs'
import { dirname, join, relative } from 'node:path'

const distinct = items => [...new Set(items)]
const text = value => typeof value === 'string' && value.trim().length > 0
const list = items => Array.isArray(items) && items.length > 0 && items.every(text)
const matches = (path, prefix) => prefix.endsWith('/')
  ? path === prefix.slice(0, -1) || path.startsWith(prefix)
  : path === prefix

// Cargo's "name" is the actual package even if its local import has a rename.
// No target filter: a platform edge matters even on a different developer OS.
export function workspaceMembers(metadata, policy) {
  const ids = new Set(metadata.workspace_members)
  const packages = metadata.packages.filter(pkg => ids.has(pkg.id))
  if (!packages.length || packages.length !== ids.size) throw new Error('Incomplete cargo metadata')
  const names = new Set(packages.map(pkg => pkg.name))
  return packages.map(pkg => {
    const edges = kind => distinct(pkg.dependencies
      .filter(dep => dep.kind === kind && names.has(dep.name))
      .map(dep => dep.name)).sort()
    return {
      name: pkg.name,
      path: relative(metadata.workspace_root, dirname(pkg.manifest_path)).replaceAll('\\', '/'),
      normal: edges(null), dev: edges('dev'), build: edges('build'), allowed: policy[pkg.name]
    }
  })
}

// Directory rules always end in '/'. A generated subtree overrides web/;
// a file rule cannot accidentally claim a same-prefix directory.
function areaFor(areas, path) {
  let selected
  let length = -1
  for (const area of areas) {
    for (const prefix of area.paths) {
      if (prefix.length > length && matches(path, prefix)) {
        selected = area
        length = prefix.length
      }
    }
  }
  return selected
}

function validateRules(root, rules, scenarios, errors) {
  const ids = new Set()
  const prefixes = new Set()
  for (const rule of rules) {
    if (!text(rule?.id) || ids.has(rule.id)) {
      errors.push('Missing or duplicate impact id: ' + rule?.id)
      continue
    }
    ids.add(rule.id)
    const error = message => errors.push('[' + rule.id + '] ' + message)
    for (const field of ['paths', 'design', 'verify', ...(scenarios ? ['trace'] : [])]) {
      if (!list(rule[field])) error('missing or empty ' + field)
    }
    if (list(rule.paths) && !scenarios) {
      for (const prefix of rule.paths) {
        if (prefixes.has(prefix)) error('duplicate path ' + prefix)
        prefixes.add(prefix)
      }
    }
    for (const field of ['design', 'trace']) {
      if (!list(rule[field])) continue
      for (const path of rule[field]) {
        if (!statSync(join(root, path), { throwIfNoEntry: false })?.isFile()) error('missing ' + field + ' file ' + path)
      }
    }
  }
}

export function validateMatrix(root, matrix, members) {
  const errors = []
  if (!Array.isArray(matrix.areas) || !Array.isArray(matrix.scenarios)) return ['Missing areas or scenarios']
  validateRules(root, matrix.areas, false, errors)
  validateRules(root, matrix.scenarios, true, errors)
  if (!text(matrix.workspace?.when) || !text(matrix.workspace?.command)) errors.push('Missing workspace verification')
  if (errors.length) return errors

  const index = readFileSync(join(root, 'docs/modules/README.md'), 'utf8')
  for (const member of [...members, { name: 'web', path: 'web' }]) {
    // An exact file rule named like a member would not cover its source files.
    const area = areaFor(matrix.areas, member.path + '/')
    if (!area) {
      errors.push('No change-impact area for ' + member.path)
      continue
    }
    const file = member.name + '.md'
    if (!area.design.includes('docs/modules/' + file)) errors.push('Missing module design for ' + member.name)
    if (!index.includes('](' + file + ')')) errors.push('Module index missing ' + file)
    if (member.name !== 'web' && !Array.isArray(member.allowed)) errors.push('No dependency policy for ' + member.name)
    member.design = area.design
    member.verify = area.verify
  }
  return errors
}

export function describeChanges(matrix, members, paths, errors) {
  const changes = []
  for (const path of paths) {
    const area = areaFor(matrix.areas, path)
    if (!area) {
      errors.push('Unclassified path ' + path + '. Review scripts/change-impact.json and select checks manually.')
      continue
    }
    const owner = area.owner ?? members.find(member => matches(path, member.path + '/'))?.name ?? area.id
    const scenarios = matrix.scenarios.filter(rule => rule.paths.some(prefix => matches(path, prefix)))
    const sources = [area, ...scenarios]
    changes.push({
      path, owner, area: area.id, note: area.note,
      callers: members.filter(member => member.normal.includes(owner)).map(member => member.name).sort(),
      design: distinct(sources.flatMap(source => source.design)),
      verify: distinct(sources.flatMap(source => source.verify)),
      scenarios: scenarios.map(rule => rule.id),
      trace: distinct(scenarios.flatMap(rule => rule.trace)),
      workspace: sources.some(source => source.workspace)
    })
  }
  return changes
}
