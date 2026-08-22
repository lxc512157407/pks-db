// Monaco 同源运行时派生脚本（plan31 1.4）
// @monaco-editor/react 默认从 jsdelivr CDN 动态拉取 monaco——离线/内网部署拉不到时
// Editor suspense 挂起，连带整棵子树交互失效。QueryEditor.tsx 里已
// loader.config({ paths: { vs: '/vs' } }) 指向同源；本脚本把
// node_modules/monaco-editor/min/vs 拷入 public/vs，vite 构建时原样带进 dist，
// build.rs 嵌入清单随之生效。vendor 派生物不入 git（.gitignore: public/vs）。
import { cpSync, existsSync, rmSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import path from 'node:path'

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)))
const src = path.resolve(root, 'node_modules/monaco-editor/min/vs')
const dst = path.resolve(root, 'public/vs')

if (!existsSync(src)) {
  console.error('[copy-monaco] node_modules/monaco-editor/min/vs 不存在——先 npm install')
  process.exit(1)
}
rmSync(dst, { recursive: true, force: true })
cpSync(src, dst, { recursive: true })
console.log('[copy-monaco] public/vs 已就绪（同源 Monaco 运行时，' + dst + '）')
