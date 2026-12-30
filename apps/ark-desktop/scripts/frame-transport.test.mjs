import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import vm from 'node:vm'

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8')
const sdk = read('../../../web/public/ark-app-sdk.js')

function frame(embedded = true) {
  const callbacks = {}
  const sent = []
  const parent = {}
  const window = {
    origin: 'null',
    addEventListener: (type, fn) => { callbacks[type] = fn },
    removeEventListener() {}
  }
  if (embedded) {
    // Wry installs a non-configurable facade even on opaque srcdoc documents.
    Object.defineProperty(window, '__TAURI_INTERNALS__', { value: { plugins: {} } })
    window.chrome = { webview: { postMessage: text => sent.push(JSON.parse(text)) } }
    Object.defineProperty(window, 'ipc', {
      value: Object.freeze({ postMessage: s => window.chrome.webview.postMessage(s) })
    })
  }
  const document = {
    documentElement: { dataset: {}, style: {} },
    createElement: () => ({ content: { querySelectorAll: () => [] } }),
    body: { replaceChildren() {} }
  }
  const context = vm.createContext({
    window, top: parent, parent, location: { href: 'about:srcdoc' }, document
  })
  window.top = parent
  function initialize() {
    const init = read('../src-tauri/src/windows-ipc.js').replace('__INVOKE_KEY__', '"test-key"')
    vm.runInContext(init, context)
  }
  async function open() {
    vm.runInContext(sdk, context)
    let result
    callbacks.message({
      source: parent,
      ports: [{ postMessage: data => { result = data } }],
      data: { type: 'ark:open', html: '<div>App</div>', locale: 'en', theme: 'dark' }
    })
    await new Promise(resolve => setImmediate(resolve))
    return result
  }
  return { window, sent, initialize, open }
}

test('the Windows shell installs the restricted transport and the shared SDK together', () => {
  const host = read('../src-tauri/src/host.rs')
  const runtime = read('../src-tauri/src/runtime.rs')
  assert.match(host, /\.invoke_system\(include_str!\("windows-ipc\.js"\)\)/)
  assert.match(runtime, /initialization_script_for_all_frames\([\s\S]*__ARK_FRAME_SDK__[\s\S]*web\/public\/ark-app-sdk\.js/)
})

test('an ordinary sandbox can still start the SDK', async () => {
  const f = frame(false)
  assert.equal((await f.open()).type, 'ark:ready')
})

test('refuse a live desktop transport or a partial imitation of the disabled state', async () => {
  for (const mode of ['active', 'unlocked', 'chrome', 'global', 'accessor']) {
    const f = frame()
    const host = f.window.__TAURI_INTERNALS__
    if (mode === 'active') host.postMessage = () => {}
    if (mode === 'unlocked') {
      f.window.chrome = undefined
      host.postMessage = null
    }
    if (mode === 'chrome') Object.defineProperty(host, 'postMessage', { value: null })
    if (mode === 'global') f.window.__TAURI__ = {}
    if (mode === 'accessor') {
      Object.defineProperty(host, 'postMessage', { value: null })
      Object.defineProperty(f.window, 'chrome', { configurable: false, get: () => undefined })
    }
    const result = await f.open()
    assert.equal(result.type, 'ark:error')
    assert.equal(result.reason, 'isolation')
    assert.equal(f.window.ark, undefined)
  }
})

test('WebView2 subframe disables both native transports before SDK setup', async () => {
  const f = frame()
  f.initialize()
  const host = f.window.__TAURI_INTERNALS__
  assert.equal(host.postMessage, null)
  assert.equal(f.window.chrome, undefined)
  assert.throws(() => { host.postMessage = () => {} })
  assert.throws(() => { f.window.chrome = {} })
  assert.throws(() => f.window.ipc.postMessage('test'))
  assert.equal((await f.open()).type, 'ark:ready')
  assert.equal(typeof f.window.ark.code.list, 'function')
  assert.deepEqual(f.sent, [])
})

test('only the desktop top document sends JSON commands with its private key', () => {
  const f = frame()
  f.window.top = f.window
  f.initialize()
  const post = f.window.__TAURI_INTERNALS__.postMessage
  assert.equal(typeof post, 'function')
  assert.ok(!post.toString().includes('test-key'))
  const payload = { path: 'example', bytes: [0, 1, 255] }
  post({ cmd: 'save_file', payload, callback: 17, error: 21 })
  assert.deepEqual(f.sent, [{
    cmd: 'save_file', payload, callback: 17, error: 21,
    options: { customProtocolIpcBlocked: true }, __TAURI_INVOKE_KEY__: 'test-key'
  }])
})
