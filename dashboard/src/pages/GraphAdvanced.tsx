import { useState } from 'react'
import { Network, Play, Loader2, CheckCircle, GitBranch, BarChart3, Share2, Search } from 'lucide-react'
import { db } from '../lib/api'

const TABS = [
  { id: 'top_nodes', label: 'Top 节点', icon: BarChart3, desc: '查询图中度数最高的节点' },
  { id: 'degree', label: '节点度数', icon: Search, desc: '查询单个节点的入度/出度' },
  { id: 'path', label: '最短路径', icon: GitBranch, desc: '查找两个节点间的最短路径' },
  { id: 'triple', label: '知识图谱三元组', icon: Share2, desc: '添加/查询 RDF 三元组 (subject-predicate-object)' },
  { id: 'stats', label: '图谱统计', icon: BarChart3, desc: '节点数、边数、密度等统计信息' },
] as const

export default function GraphAdvanced() {
  const [tab, setTab] = useState<string>('top_nodes')
  const [table, setTable] = useState('')
  const [node, setNode] = useState('')
  const [src, setSrc] = useState('')
  const [dst, setDst] = useState('')
  const [subject, setSubject] = useState('')
  const [predicate, setPredicate] = useState('')
  const [obj, setObj] = useState('')
  const [limit, setLimit] = useState(10)
  const [maxDepth, setMaxDepth] = useState(3)
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      let args: Record<string, any> = { table }
      if (tab === 'top_nodes') args = { table, action: 'top_nodes', limit }
      else if (tab === 'degree') args = { table, node }
      else if (tab === 'path') args = { table, src, dst, mode: 'shortest_path' }
      else if (tab === 'triple') {
        if (subject) args = { table, subject, predicate, object: obj }
        else args = { table, action: 'kg_query', subject: '', predicate, object: obj }
      } else if (tab === 'stats') args = { table, action: 'kg_stats' }

      const resp = await db.dsqp('graph', args)
      setResult(resp)
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  const currentTab = TABS.find((t) => t.id === tab)!

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Network className="h-5 w-5 text-accent" /> 高级图谱
      </h1>

      {/* Tab 选择 */}
      <div className="flex gap-2">
        {TABS.map((t) => (
          <button key={t.id} onClick={() => { setTab(t.id); setResult(null) }}
            className={`flex items-center gap-1.5 rounded-lg border px-3 py-2 text-xs transition-colors ${
              tab === t.id ? 'border-accent bg-accent-dim text-accent' : 'border-border bg-bg-card text-text-secondary hover:bg-bg-hover'
            }`}>
            <t.icon className="h-3.5 w-3.5" /> {t.label}
          </button>
        ))}
      </div>

      <p className="text-xs text-text-muted">{currentTab.desc}</p>

      {/* 参数区 */}
      <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
        <div className="grid grid-cols-2 gap-3">
          <div className="space-y-1">
            <label className="text-xs text-text-secondary">表名</label>
            <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="图所在的表"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>

          {tab === 'top_nodes' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">Top N</label>
              <input type="number" value={limit} onChange={(e) => setLimit(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'degree' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">节点 ID</label>
              <input value={node} onChange={(e) => setNode(e.target.value)} placeholder="node_id"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'path' && (
            <>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">起点</label>
                <input value={src} onChange={(e) => setSrc(e.target.value)} placeholder="src"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">终点</label>
                <input value={dst} onChange={(e) => setDst(e.target.value)} placeholder="dst"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
            </>
          )}

          {tab === 'triple' && (
            <>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">主语 (Subject)</label>
                <input value={subject} onChange={(e) => setSubject(e.target.value)} placeholder="如: person_1"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">谓词 (Predicate)</label>
                <input value={predicate} onChange={(e) => setPredicate(e.target.value)} placeholder="如: knows"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">宾语 (Object)</label>
                <input value={obj} onChange={(e) => setObj(e.target.value)} placeholder="如: person_2"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">最大深度</label>
                <input type="number" value={maxDepth} onChange={(e) => setMaxDepth(Number(e.target.value))}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
            </>
          )}
        </div>

        <button onClick={execute} disabled={busy || !table}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
          执行查询
        </button>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> 查询结果
          </h3>
          <pre className="mt-2 max-h-80 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}