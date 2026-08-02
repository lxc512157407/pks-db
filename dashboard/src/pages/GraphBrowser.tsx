import { useState } from 'react'
import { Network, ExternalLink, Loader2, GitBranch, Search } from 'lucide-react'
import { db } from '../lib/api'

export default function GraphBrowser() {
  const [table, setTable] = useState('')
  const [srcNode, setSrcNode] = useState('')
  const [dstNode, setDstNode] = useState('')
  const [result, setResult] = useState<any>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')

  async function queryEdges() {
    if (!table || !srcNode) return
    setLoading(true)
    setError('')
    setResult(null)
    try {
      const r = await db.graphQueryEdge(table, srcNode)
      setResult(r)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  async function shortestPath() {
    if (!table || !srcNode || !dstNode) return
    setLoading(true)
    setError('')
    setResult(null)
    try {
      const r = await db.graphShortestPath(table, srcNode, dstNode)
      setResult(r)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Network className="h-5 w-5 text-accent" /> 图谱浏览器
      </h1>

      <div className="grid grid-cols-2 gap-4">
        {/* 边查询 */}
        <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
          <h2 className="text-sm font-medium text-text-primary flex items-center gap-2">
            <ExternalLink className="h-4 w-4 text-accent" /> 邻边查询
          </h2>
          <div className="flex gap-2">
            <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="图表名"
              className="w-32 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
            <input value={srcNode} onChange={(e) => setSrcNode(e.target.value)} placeholder="源节点 ID"
              className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
            <button onClick={queryEdges} disabled={loading || !table || !srcNode}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />} 查询
            </button>
          </div>
        </div>

        {/* 最短路径 */}
        <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
          <h2 className="text-sm font-medium text-text-primary flex items-center gap-2">
            <GitBranch className="h-4 w-4 text-accent" /> 最短路径
          </h2>
          <div className="flex gap-2">
            <input value={srcNode} onChange={(e) => setSrcNode(e.target.value)} placeholder="源节点"
              className="w-32 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
            <input value={dstNode} onChange={(e) => setDstNode(e.target.value)} placeholder="目标节点"
              className="w-32 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
            <button onClick={shortestPath} disabled={loading || !table || !srcNode || !dstNode}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />} 查询
            </button>
          </div>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}

      {result && (
        <div className="rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">结果</div>
          <pre className="max-h-96 overflow-auto p-4 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}

      {!result && !error && (
        <div className="rounded-xl border border-border bg-bg-card p-12 text-center text-sm text-text-muted">
          <Network className="mx-auto mb-3 h-10 w-10 text-text-muted" />
          输入图表名和节点 ID 查询邻边或最短路径
        </div>
      )}
    </div>
  )
}