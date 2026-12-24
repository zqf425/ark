// @vitest-environment jsdom
import { describe, expect, it } from 'vitest'
import { installBrowserStubs, mountWithProviders, settle } from '../testing/react-harness'
import { Markdown } from './Markdown'

describe('Markdown streaming highlight', () => {
  it('streaming=true 不高亮，结束后同文本重新高亮', async () => {
    installBrowserStubs()
    const text = '```js\nconst a = 1\n```\n'
    const harness = await mountWithProviders(<Markdown text={text} streaming />)
    await settle()
    expect(harness.host.innerHTML).not.toContain('hljs-keyword')
    await harness.render(<Markdown text={text} streaming={false} />)
    await settle()
    expect(harness.host.innerHTML).toContain('hljs-keyword')
    await harness.unmount()
  })
})
