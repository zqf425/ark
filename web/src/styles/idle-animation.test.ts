/**
 * 空闲态合成预算钉子：页面上常驻、不随用户动作出现的无限 CSS 动画实测占了
 * 空闲桌面绝大部分 CPU（`document.getAnimations()` 在空闲态只抓到这几条）。
 * CSS 无法在 jsdom 里计算，故按 reply-prose-layout.test 的先例读源码钉住：
 * 运行中会话行的 mark 与状态栏在线圆点只允许静态样式，且对应的 @keyframes 不得复活。
 */
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const SHELL_CSS = 'styles/velocity-shell.css'
const CONSOLE_CSS = 'features/console/console-shell.css'

function readSource(relative: string): string {
  return readFileSync(fileURLToPath(new URL(`../${relative}`, import.meta.url)), 'utf8')
}

/** 取一个顶层 `selector { … }` 块；选择器必须落在行首，避免命中复合选择器的尾巴。 */
function cssBlock(css: string, selector: string): string {
  const start = css.indexOf(`\n${selector} {`)
  if (start < 0) return ''
  const end = css.indexOf('\n}', start)
  return css.slice(start, end)
}

describe('常驻元素不得挂无限动画', () => {
  it('运行中会话行的 mark 只保留静态强调色与静态环', () => {
    const shell = readSource(SHELL_CSS)
    expect(cssBlock(shell, '.ark-threadrow.is-running .ark-threadrow__mark')).not.toContain('animation')
    expect(cssBlock(shell, '.ark-threadrow.is-running .ark-threadrow__mark::after')).not.toContain('animation')
    expect(shell).not.toContain('ark-thread-mark-pulse')
    expect(shell).not.toContain('ark-thread-mark-blink')
    expect(shell).not.toContain('ark-thread-mark-orbit')
  })

  it('状态栏在线圆点是静态强调色加静态环', () => {
    const consoleCss = readSource(CONSOLE_CSS)
    const live = cssBlock(consoleCss, '.console-dot--live')
    expect(live).toContain('background: var(--ark-accent)')
    expect(live).toContain('box-shadow: 0 0 0 3px var(--ark-accent-soft)')
    expect(live).not.toContain('animation')
    expect(consoleCss).not.toContain('console-live-pulse')
  })
})
