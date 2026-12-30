// WebView2 also runs document-creation scripts in sandboxed frames. Gate the
// transport itself, before the SDK or any plugin code can run. Wry installs
// window.ipc as a frozen facade which looks up window.chrome.webview on use.
;(() => {
  const host = window.__TAURI_INTERNALS__
  if (window !== window.top) {
    Object.defineProperty(window, 'chrome', { value: undefined, writable: false, configurable: false })
    Object.defineProperty(host, 'postMessage', { value: null, writable: false, configurable: false })
    return
  }

  // All ark desktop commands have JSON arguments. Use Tauri's WebMessage
  // transport with direct callbacks, keeping the key inside the top closure.
  const key = __INVOKE_KEY__
  Object.defineProperty(host, 'postMessage', {
    value({ cmd, callback, error, payload, options }) {
      window.ipc.postMessage(JSON.stringify({
        cmd, callback, error, payload,
        options: { ...options, customProtocolIpcBlocked: true },
        __TAURI_INVOKE_KEY__: key
      }))
    }
  })
})()
