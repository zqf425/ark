import { build } from 'esbuild'
import { mkdir, copyFile, readFile, writeFile } from 'node:fs/promises'

const read = path => readFile(path, 'utf8')
const result = await build({
  entryPoints: ['src/main.js'], write: false, bundle: true, minify: true,
  platform: 'browser', format: 'iife', target: 'es2022', charset: 'utf8'
})
const script = result.outputFiles[0].text
const template = await read('src/page.html')
const css = await read('src/page.css')
const license = await read('node_modules/yaml/LICENSE')
if (/<\/script/i.test(script) || /<\/style/i.test(css)) throw new Error('Unsafe inline asset')
const html = template.replace('<!-- styles -->', () => '<style>' + css + '</style>')
  .replace('<!-- app -->', () => '<script>/*! yaml\n' + license + '*/\n' + script + '</script>')
await mkdir('dist/ui', { recursive: true })
await mkdir('dist/prompts', { recursive: true })
await copyFile('plugin.json', 'dist/plugin.json')
await copyFile('prompts/discover.md', 'dist/prompts/discover.md')
await writeFile('dist/ui/index.html', html)
console.log('dist/ui/index.html', Buffer.byteLength(html), 'bytes')
