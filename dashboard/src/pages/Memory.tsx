import { useState } from 'react'
import { Brain, Loader2, Send } from 'lucide-react'
import { db } from '../lib/api'

export default function Memory() {
  const [table, setTable] = useState('agent_mem')
  const [content, setContent] = useState('')
  const [query, setQuery] = useState('')
  const [results, setResults] = useState<any>(null)
  const [loading, setLoading] = useState(false)
  const [msg, setMsg] = useState('')

  async function remember() {
    setLoading(true)
    setMsg('')
    try {
      await db.remember(table, content)
      setContent('')
      setMsg('已记住')
    } catch (e: any) { setMsg('失败：' + e.message) } finally { setLoading(false) }
  }

  async function recall() {
    setLoading(true)
    try {
      const resp = await db.recall(table, query, 5)
      setResults(resp)
    } catch (e: any) { setResults({ error: e.message }) } finally { setLoading(false) }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="text-xl font-semibold text-text-primary">Agent Memory</h1>
      <div className="grid grid-cols-2 gap-4">
        <div className="space-y-2 rounded-xl border border-border bg-bg-card p-4">
          <label className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Brain className="h-4 w-4 text-accent" /> 记住
          </label>
          <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="表名"
            className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          <textarea value={content} onChange={(e) => setContent(e.target.value)} placeholder="内容..."
            className="h-24 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          <button onClick={remember} disabled={loading || !content}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Send className="h-3.5 w-3.5" />} 记住
          </button>
          {msg && <p className={`text-xs ${msg.startsWith('失败') ? 'text-danger' : 'text-success'}`}>{msg}</p>}
        </div>
        <div className="space-y-2 rounded-xl border border-border bg-bg-card p-4">
          <label className="text-sm font-medium text-text-primary">回忆</label>
          <input value={query} onChange={(e) => setQuery(e.target.value)} placeholder="搜索关键词..."
            className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          <button onClick={recall} disabled={loading || !query}
            className="rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">回忆</button>
        </div>
      </div>
      {results && (
        <div className="rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">回忆结果</div>
          <pre className="max-h-96 overflow-auto p-4 font-mono text-xs text-text-secondary">{JSON.stringify(results, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}