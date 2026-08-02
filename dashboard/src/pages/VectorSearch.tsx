import { useState } from 'react'
import { Search, Loader2 } from 'lucide-react'
import { db } from '../lib/api'

export default function VectorSearch() {
  const [table, setTable] = useState('')
  const [topK, setTopK] = useState(10)
  const [results, setResults] = useState<any>(null)
  const [loading, setLoading] = useState(false)

  async function search() {
    if (!table) return
    setLoading(true)
    try {
      const vector = Array(128).fill(0).map(() => Math.random() * 2 - 1)
      const resp = await db.vectorSearch(table, vector, topK)
      setResults(resp)
    } catch (e: any) {
      setResults({ error: e.message })
    } finally {
      setLoading(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="text-xl font-semibold text-text-primary">向量检索</h1>
      <p className="text-sm text-text-muted">演示使用随机 128 维向量查询，生产环境应使用 Embedding 服务生成向量。</p>
      <div className="flex gap-3 rounded-xl border border-border bg-bg-card p-4">
        <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="向量表名"
          className="w-40 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
        <label className="flex items-center gap-2 text-sm text-text-muted">
          Top-K <input type="number" value={topK} onChange={(e) => setTopK(Number(e.target.value))}
            className="w-20 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
        </label>
        <button onClick={search} disabled={loading || !table}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />} 搜索
        </button>
      </div>
      {results && (
        <div className="rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">Top-K 结果</div>
          <pre className="max-h-96 overflow-auto p-4 font-mono text-xs text-text-secondary">{JSON.stringify(results, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}