import { exportClash, exportLinks } from './config.js'
import { collect, readSummary, summarize, validateManual, visibleRows } from './discovery.js'
import { translator } from './i18n.js'
import { regions } from './proxy.js'

const ark = window.ark
const t = translator(ark.locale)
const $ = selector => document.querySelector(selector)
const all = selector => [...document.querySelectorAll(selector)]
const areas = regions.map(row => [row[0], row[ark.locale === 'en' ? 2 : 1]])
const historyKey = 'search.history.v1'
const pageSize = 25
let history = []
const initialHistory = ark.storage.get(historyKey).then(readSummary).catch(() => null)
let result = null
let selection = new Set()
let visible = []
let page = 1
let active = null
let exporting = false

function options(selector, values) {
  $(selector).replaceChildren(...values.map(([value, text]) => new Option(text, value)))
}

function notice(text = '', selector = '#notice') {
  $(selector).textContent = text
  $(selector).hidden = !text
}

function showPage(key) {
  for (const button of all('nav button')) {
    const id = button.dataset.page
    button.setAttribute('aria-pressed', String(id === key))
    $('#' + id).hidden = id !== key
  }
}

function tableRow(table, values) {
  const row = table.insertRow()
  for (const value of values) {
    const cell = row.insertCell()
    if (value instanceof Element) cell.append(value)
    else cell.textContent = value
  }
}

function renderSummaryTable(section, rows) {
  const body = $(section + ' tbody')
  body.replaceChildren()
  $(section + ' .empty').hidden = rows.length > 0
  $(section + ' .table').hidden = !rows.length
  for (const row of rows) tableRow(body, row)
}

function renderHistory() {
  const format = new Intl.DateTimeFormat(ark.locale, { dateStyle: 'medium', timeStyle: 'short' })
  $('#clear').disabled = !history.length
  renderSummaryTable('#history', history.map(row =>
    [format.format(row.time), row.sources, row.nodes, row.duplicates, row.rejected]))
}

async function saveHistory(rows) {
  $('#clear').disabled = true
  try {
    await ark.storage.set(historyKey, JSON.stringify(rows))
    history = rows
  } catch {
    notice(t('storageFailed'))
  } finally {
    renderHistory()
  }
}

function selected() {
  return visible.filter(node => selection.has(node))
}

function refreshSelection() {
  const count = selected().length
  $('#selection').textContent = t('selected', { count, total: visible.length })
  $('#selectAll').checked = visible.length > 0 && count === visible.length
  $('#selectAll').indeterminate = count > 0 && count < visible.length
  for (const button of all('.export button')) button.disabled = !count || exporting
  $('#start').disabled = exporting || !!active
  $('#only').disabled = exporting || !!active || !$('#manual').value.trim()
}

function tick(node, checked) {
  if (checked) selection.add(node)
  else selection.delete(node)
}

function renderRows() {
  const table = $('#nodes tbody')
  table.replaceChildren()
  $('#no-match').hidden = visible.length > 0
  $('#nodes').hidden = !visible.length
  for (const node of visible.slice((page - 1) * pageSize, page * pageSize)) {
    const { region, proxy, sources } = node
    const checkbox = document.createElement('input')
    checkbox.type = 'checkbox'
    checkbox.checked = selection.has(node)
    checkbox.setAttribute('aria-label', t('select') + ' ' + proxy.server + ':' + proxy.port)
    checkbox.onchange = () => {
      tick(node, checkbox.checked)
      refreshSelection()
    }
    const label = areas.find(([code]) => code === region)?.[1] ?? '—'
    tableRow(table, [checkbox, label, proxy.type.toUpperCase(), proxy.server + ':' + proxy.port, sources.join(', ')])
  }
  const total = Math.ceil(visible.length / pageSize)
  $('.pages').hidden = total <= 1
  $('#page').textContent = t('page', { page, total })
  $('#previous').disabled = page === 1
  $('#next').disabled = page >= total
  refreshSelection()
}

function applyFilters() {
  visible = visibleRows(result.nodes, {
    host: $('#filterHost').value, region: $('#filterRegion').value,
    type: $('#filterType').value, term: $('#term').value
  })
  page = 1
  notice('', '#feedback')
  renderRows()
}

function updateResults(summary) {
  const { nodes, sources } = result
  $('#node-count').textContent = nodes.length
  $('#source-count').textContent = sources.length
  $('#results').hidden = !nodes.length
  notice(nodes.length ? '' : t(sources.length ? 'noValid' : 'none'), '#empty')
  $('#totals').textContent = t('results', summary)
  const types = [...new Set(nodes.map(n => n.proxy.type))].sort()
  const hosts = [...new Set(nodes.flatMap(n => n.sources))].sort()
  options('#filterType', [['', t('anyType')], ...types.map(type => [type, type.toUpperCase()])])
  options('#filterHost', [['', t('anyHost')], ...hosts.map(host => [host, host])])
  options('#filterRegion', [['', t('anyRegion')], ...areas.filter(([code]) => nodes.some(n => n.region === code))])
  $('#term').value = ''
  selection = new Set(nodes)
  applyFilters()
  renderSummaryTable('#sources', sources.map(row =>
    [row.host, t(row.status), row.count, row.rejected]))
  const warnings = []
  if (result.limited) warnings.push(t('limit'))
  if (result.usedFallback) warnings.push(t(result.searchFailed ? 'fallbackAfterFailure' : 'fallback'))
  else if (result.searchFailed) warnings.push(t('partial'))
  notice(warnings.join(' '))
}

async function send(kind) {
  if (exporting || !selected().length) return
  exporting = true
  refreshSelection()
  try {
    const content = kind === 'yaml' ? exportClash(selected()) : exportLinks(selected())
    if (kind === 'copy') await ark.clipboard.writeText(content)
    else await ark.files.export({ filename: kind === 'yaml' ? 'clash.yaml' : 'hiddify.txt', content })
    notice(t(kind === 'copy' ? 'copied' : 'saved'), '#feedback')
  } catch (error) {
    notice(t(error.code === 'denied' ? 'denied' : 'exportFailed'), '#feedback')
  } finally {
    exporting = false
    refreshSelection()
  }
}

function progress(event) {
  $('#phase').textContent = t(event.phase, event)
}

function resetResults() {
  result = null
  selection.clear()
  visible = []
  notice()
  notice('', '#empty')
  $('#node-count').textContent = ''
  $('#source-count').textContent = ''
  $('#nodes tbody').replaceChildren()
  renderSummaryTable('#sources', [])
  $('#results').hidden = true
  $('#guide').hidden = true
  showPage('list')
}

function busy(value) {
  $('.progress').hidden = !value
  $('.mast').classList.toggle('busy', value)
  for (const field of all('.query select, #manual, #start')) field.disabled = value
  refreshSelection()
}

async function start(manualOnly) {
  if (active || exporting) return
  const manual = $('#manual').value.trim()
  try {
    validateManual(manual)
  } catch {
    notice(t('invalid'))
    return
  }
  active = new AbortController()
  const options = { locale: ark.locale, region: $('#region').value, days: Number($('#days').value),
    manual, manualOnly }
  resetResults()
  busy(true)
  progress({ phase: 'queued' })
  try {
    result = await collect(ark, options, progress, active.signal)
    const summary = summarize(result)
    updateResults(summary)
    $('.progress').hidden = true
    await initialHistory
    await saveHistory([summary, ...history].slice(0, 10))
  } catch (error) {
    const stopped = active.signal.aborted || error.code === 'cancelled'
    notice(t(stopped ? 'stop' : error.code === 'denied' ? 'denied' : 'failedRun'))
    $('#guide').hidden = false
  } finally {
    active = null
    busy(false)
  }
}

function setup() {
  document.documentElement.dataset.theme = ark.theme
  document.documentElement.lang = ark.locale
  for (const el of all('[data-i]')) el.textContent = t(el.dataset.i)
  for (const el of all('[data-label]')) el.setAttribute('aria-label', t(el.dataset.label))
  options('#region', [['', t('anyRegion')], ...areas])
  options('#days', [7, 1, 3, 14, 30].map(n => [n, t('recent', { n })]))
  $('#term').placeholder = t('search')
  for (const button of all('nav button')) button.onclick = () => showPage(button.dataset.page)
  for (const field of all('.filters select')) field.onchange = applyFilters
  for (const button of all('.export button')) button.onclick = () => send(button.id)
  $('#term').oninput = applyFilters
  $('#manual').oninput = refreshSelection
  $('#start').onclick = () => start(false)
  $('#only').onclick = () => start(true)
  $('#cancel').onclick = () => {
    if (!active) return
    active.abort()
    ark.sources.cancel().catch(() => {})
  }
  $('#clear').onclick = () => saveHistory([])
  $('#selectAll').onchange = event => {
    for (const item of visible) tick(item, event.target.checked)
    renderRows()
  }
  $('#previous').onclick = () => { page--; renderRows() }
  $('#next').onclick = () => { page++; renderRows() }
  showPage('list')
  renderSummaryTable('#sources', [])
  refreshSelection()
  renderHistory()
  initialHistory.then(rows => {
    if (rows === null) notice(t('storageFailed'))
    else history = rows
    renderHistory()
  })
}

setup()
