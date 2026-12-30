// Classic bootstrap for the opaque srcdoc frame. Never load a plugin in the shell.
;(() => {
  'use strict'
  if (window === parent || window.origin !== 'null' || location.href !== 'about:srcdoc') return

  function createClient(port) {
    const pending = new Map()
    let sequence = 0

    port.onmessage = ({ data }) => {
      const request = pending.get(data?.id)
      if (!request) return
      if (data.phase) {
        request.progress?.(data.phase)
        return
      }
      pending.delete(data.id)
      if (data.error) request.reject(Object.assign(new Error(data.error), { code: data.code }))
      else request.resolve(data.value)
    }

    function call(method, args, progress) {
      const id = ++sequence
      return new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject, progress })
        try {
          port.postMessage({ id, method, args })
        } catch (error) {
          pending.delete(id)
          reject(error)
        }
      })
    }

    function run(args) {
      const job = sequence + 1
      const listeners = new Set()
      let current
      return new Promise((accept, reject) => {
        const result = call('agent.run', args, (phase) => {
          current = phase
          accept(task)
          for (const listener of listeners) listener(phase)
        })
        const task = Object.freeze({
          onProgress(listener) {
            listeners.add(listener)
            listener(current)
            return () => listeners.delete(listener)
          },
          cancel: () => call('cancel', { job }),
          result: () => result
        })
        // Reject startup errors even if the host declined before a task existed.
        result.catch(reject)
      })
    }

    const inspect = (ref) => call('inspect', { ref })
    const inspectUrl = (url) => call('inspectUrl', { url })
    return {
      agent: { run },
      code: {
        list: () => call('code.list', {}),
        create: ({ ticket, intake }) => call('code.create', { ticket, intake }),
        open: (id) => call('code.open', { id }),
        pause: (id) => call('code.pause', { id })
      },
      sources: {
        inspect,
        inspectUrl,
        cancel: () => call('cancelReads', {}),
        read: async (ref) => (await inspect(ref)).content,
        readUrl: async (url) => (await inspectUrl(url)).content
      },
      files: { export: (args) => call('files.export', args) },
      clipboard: { writeText: (text) => call('clipboard.write', { text }) },
      storage: {
        get: (key) => call('storage.get', { key }),
        set: (key, value) => call('storage.set', { key, value })
      }
    }
  }

  // Parse inert markup only inside the sandbox. Scripts run in document order
  // via frame-owned blobs, so the parent never needs unsafe-inline or eval.
  async function render(html) {
    const template = document.createElement('template')
    template.innerHTML = html
    const content = template.content
    const scripts = Array.from(content.querySelectorAll('script'))
    for (const item of content.querySelectorAll('script, meta, link, base, iframe, object, embed')) item.remove()
    document.body.replaceChildren(content)
    for (const item of scripts) {
      if (item.hasAttribute('src')) throw new Error()
      const url = URL.createObjectURL(new Blob([item.textContent], { type: 'text/javascript' }))
      try {
        await new Promise((resolve, reject) => {
          const script = document.createElement('script')
          script.src = url
          script.onload = resolve
          script.onerror = reject
          document.body.append(script)
        })
      } finally {
        URL.revokeObjectURL(url)
      }
    }
  }

  // Check the actual property locks before handing the frame any plugin
  // code. A missing, writable or accessor property cannot attest isolation.
  function locked(obj, key, value) {
    const d = Object.getOwnPropertyDescriptor(obj, key)
    return d?.configurable === false && d.writable === false && d.value === value
  }

  function isolated() {
    if (window.__TAURI__) return false
    const host = window.__TAURI_INTERNALS__
    if (!host) return !window.ipc && !window.chrome?.webview
    return locked(host, 'postMessage', null) && locked(window, 'chrome', undefined)
  }

  function initialize(event) {
    if (event.source !== parent || event.data?.type !== 'ark:open' || event.ports.length !== 1) return
    window.removeEventListener('message', initialize)
    const [port] = event.ports
    const { html, locale, theme } = event.data
    // Capture the port in a closure. There are no credentials or parent handles on the SDK.
    const fail = () => port.postMessage({ type: 'ark:error', reason: 'script' })
    try {
      if (!isolated()) return port.postMessage({ type: 'ark:error', reason: 'isolation' })
      // WebRTC is independent of fetch/connect-src in some browsers.
      for (const key of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'mozRTCPeerConnection']) {
        Object.defineProperty(window, key, { value: undefined, configurable: false })
      }
      Object.defineProperty(window, 'ark', { value: Object.freeze({ ...createClient(port), locale, theme }) })
      document.documentElement.lang = locale
      document.documentElement.dataset.theme = theme
      document.documentElement.style.colorScheme = theme
      window.addEventListener('error', fail, { once: true })
      render(html).then(() => port.postMessage({ type: 'ark:ready' }), fail)
    } catch {
      fail()
    }
  }
  window.addEventListener('message', initialize)
})()
