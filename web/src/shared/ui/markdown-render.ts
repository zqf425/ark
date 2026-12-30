/**
 * Markdown -> sanitized HTML, the single render path for model-authored prose.
 *
 * Assistant output is untrusted input: everything passes through DOMPurify
 * before it ever reaches `dangerouslySetInnerHTML`. Fenced blocks are
 * highlighted with highlight.js; the emitted `hljs-*` spans are plain
 * `<span class>` markup that DOMPurify keeps.
 */
import { marked, Marked } from 'marked'
import DOMPurify from 'dompurify'
import hljs from 'highlight.js/lib/common'
import markedCjkFriendly from 'marked-cjk-friendly'

/** Largest source that still gets highlight.js; beyond this, escape and bail. */
const MAX_HIGHLIGHT_CHARS = 100_000

let highlightEnabled = true

const renderer = {
  code({ text, lang }: { text: string; lang?: string }): string {
    const language = (lang ?? '').trim().split(/\s+/)[0]
    const body = !highlightEnabled || text.length > MAX_HIGHLIGHT_CHARS
      ? escapeHtml(text)
      : highlight(text, language)
    const langClass = language ? ` language-${language}` : ''
    // The block ships with its own header (language label + copy button); the
    // raw source rides in a `data-copy-source` attribute so the button works
    // without re-deriving text from the highlighted DOM.
    return (
      `<div class="ark-md-code">` +
      `<div class="ark-md-code__bar"><span class="ark-md-code__lang">${language ? escapeHtml(language) : ''}</span>` +
      `<button type="button" class="ark-md-code__copy" data-md-copy data-copy-source="${escapeAttr(text)}">` +
      `<span class="ark-md-code__copy-icon" aria-hidden="true"></span></button></div>` +
      `<pre><code class="hljs"${langClass}>${body}</code></pre></div>`
    )
  }
}

marked.use({ gfm: true, breaks: false, async: false, renderer })
// CJK emphasis fix: CommonMark leaves `**中文**` as literal asterisks when the
// flanking characters are CJK (commonmark/commonmark-spec#650). This extension
// applies the upstream CJK-friendly spec; Latin text is untouched.
marked.use(markedCjkFriendly())

function highlight(text: string, language: string | undefined): string {
  try {
    if (language && hljs.getLanguage(language)) {
      return hljs.highlight(text, { language, ignoreIllegals: true }).value
    }
    return hljs.highlightAuto(text).value
  } catch {
    // A highlighter failure must never take the message row down with it.
    return escapeHtml(text)
  }
}

export function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;')
}

/** Attribute-safe escaping: escape then strip line breaks entirely. */
function escapeAttr(text: string): string {
  return escapeHtml(text).replaceAll(/\r?\n/g, '&#10;')
}

/**
 * A inline-code fragment that may be upgraded to a file chip
 * (requirements/prose-path-links.md): path-shaped, no protocol/home/space
 * noise. The real gate is the caller's `writable` whitelist — shape alone
 * never promotes, it only *allows* promotion. A bare basename (no separator)
 * is also allowed: models habitually cite just `a.md` in prose, and the
 * whitelist's basename index decides whether that name is unambiguous.
 */
function pathShaped(text: string): boolean {
  if (text.includes('`') || /\s/.test(text)) return false
  if (text.endsWith('/') || text.endsWith('\\')) return false
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) return false // http://, file:// …
  if (text.startsWith('~') || text.startsWith('%')) return false // home, URL-enc
  if (text.includes('.') && /^[\w.-]+$/.test(text)) return true // bare `a.md`
  return text.includes('/') || text.includes('\\')
}

/**
 * Index over the write whitelist: exact paths, `/`-normalized paths and bare
 * basenames. A basename is resolvable only when exactly one whitelisted file
 * carries it — two `a.md` in different dirs stay unlinked because the click
 * could not say which one to open.
 */
function buildPathIndex(writable: readonly string[]): {
  exact: Set<string>
  normalized: Map<string, string>
  basenames: Map<string, string>
} {
  const exact = new Set(writable)
  const normalized = new Map<string, string>()
  const basenames = new Map<string, string>()
  for (const path of writable) {
    const norm = path.replace(/\\/g, '/')
    if (!normalized.has(norm)) normalized.set(norm, path)
    const base = norm.slice(norm.lastIndexOf('/') + 1)
    if (basenames.has(base)) basenames.set(base, '') // ambiguous: disable
    else basenames.set(base, path)
  }
  return { exact, normalized, basenames }
}

/**
 * Resolve a prose mention to the whitelisted path it names: exact, then
 * `/`-normalized, then a unique basename. Returns the canonical whitelisted
 * path (not the prose text) so `selectFile` always receives what the write
 * tool actually carried.
 */
function resolveMention(text: string, index: ReturnType<typeof buildPathIndex>): string | null {
  const norm = text.replace(/\\/g, '/')
  if (index.exact.has(text)) return text
  if (index.normalized.has(norm)) return index.normalized.get(norm)!
  const base = norm.slice(norm.lastIndexOf('/') + 1)
  const hit = index.basenames.get(base)
  return hit ? hit : null
}

/**
 * Promote inline `<code>` fragments that match a path this thread wrote into
 * clickable file chips. Runs on the parsed (pre-sanitize) DOM so the emitted
 * markup is renderer-owned — model input can only ever *name* a chip, never
 * craft one. Blocks (`pre code`) are program text and stay untouched; an empty
 * whitelist short-circuits to a no-op.
 */
function promotePathChips(root: HTMLElement, writable: readonly string[]): void {
  if (writable.length === 0) return
  const index = buildPathIndex(writable)
  for (const code of Array.from(root.querySelectorAll('code'))) {
    if (code.closest('pre')) continue
    const text = code.textContent ?? ''
    if (!pathShaped(text)) continue
    const resolved = resolveMention(text, index)
    if (!resolved) continue
    const chip = document.createElement('button')
    chip.type = 'button'
    chip.className = 'ark-md-filechip'
    chip.setAttribute('data-md-file', resolved)
    chip.setAttribute('title', resolved)
    chip.textContent = text
    code.replaceWith(chip)
  }
}


export type MarkdownLabels = {
  copyCode: string
  plainText: string
}

const DEFAULT_MARKDOWN_LABELS: MarkdownLabels = {
  copyCode: 'Copy code',
  plainText: 'text'
}

function localizeCodeBlocks(root: HTMLElement, labels: MarkdownLabels): void {
  for (const button of root.querySelectorAll<HTMLElement>('[data-md-copy]')) {
    button.setAttribute('aria-label', labels.copyCode)
  }
  for (const language of root.querySelectorAll<HTMLElement>('.ark-md-code__lang')) {
    if (!language.textContent) language.textContent = labels.plainText
  }
}

/** A repository owns its relative links and already-authorized images. */
export type DocumentAssets = { base: string; images: ReadonlyMap<string, string>; gallery?: ReadonlySet<string> }

// Reject raw HTML before parsing into a DOM. Sanitizing after innerHTML alone
// is too late for tags that make network requests during parsing.
function documentMarkup(text: string, assets: DocumentAssets): string {
  const parser = new Marked({
    renderer: {
      html() { return '' },
      image({ href, text }) {
        const path = href.replace(/^\.\//, '')
        if (assets.gallery?.has(path)) return ''
        const src = assets.images.get(path)
        return src && /^data:image\/(?:png|jpeg|gif|webp);base64,/i.test(src)
          ? `<img alt="${escapeAttr(text)}" src="${escapeAttr(src)}">` : escapeHtml(text)
      },
      link({ href, tokens }) {
        const label = this.parser.parseInline(tokens)
        try {
          const url = new URL(href, assets.base)
          if (url.protocol === 'https:' && !url.username && !url.password) {
            return `<a href="${escapeAttr(url.href)}">${label}</a>`
          }
        } catch { /* Invalid links remain readable. */ }
        return label
      }
    }
  }, markedCjkFriendly())
  return parser.parse(text, { async: false })
}

/** Parse, highlight and sanitize in one step; always synchronous. */
export function renderMarkdown(
  text: string,
  writable: readonly string[] = [],
  labels: MarkdownLabels = DEFAULT_MARKDOWN_LABELS,
  highlight = true,
  assets?: DocumentAssets
): string {
  // `async: false` keeps the return type a plain string: the renderer is a
  // synchronous projection step, never an async pipeline.
  const previous = highlightEnabled
  highlightEnabled = highlight
  const host = document.createElement('div')
  try {
    host.innerHTML = assets ? documentMarkup(text, assets) : marked.parse(text, { async: false })
  } finally {
    highlightEnabled = previous
  }
  localizeCodeBlocks(host, labels)
  // Path promotion happens before sanitize on renderer-owned markup only.
  if (writable.length > 0) promotePathChips(host, writable)
  // `data-*` attributes survive DOMPurify's defaults (ALLOW_DATA_ATTR), so the
  // copy button's raw source needs no extra allow-list here.
  return DOMPurify.sanitize(host.innerHTML)
}
