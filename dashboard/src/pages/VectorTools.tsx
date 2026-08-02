import { useState } from 'react'
import { Search, Loader2, CheckCircle, Database, Layers, Circle, Copy } from 'lucide-react'
import { db } from '../lib/api'

const TABS = [
  { id: 'diskann', label: 'DiskANN 搜索', desc: '大规模磁盘向量检索', icon: Database, params: ['table', 'query_text', 'k'] },
  { id: 'batch', label: '批量搜索', desc: '一次检索多条查询', icon: Layers, params: ['table', 'queries', 'k'] },
  { id: 'range', label: '范围搜索', desc: '按距离范围查询', icon: Circle, params: ['table', 'query_text', 'max_distance'] },
  { id: 'dedup', label: '向量去重', desc: '近似去重重复向量', icon: Copy, params: ['table', 'threshold'] },
] as const

export default function VectorTools() {
  const [tab, setTab] = useState<string>('diskann')
  const [table, setTable] = useState('')
  const [queryText, setQueryText] = useState('')
  const [queriesJson, setQueriesJson] = useState('["向量数据库", "AI 原生", "知识图谱"]')
  const [k, setK] = useState(10)
  const [maxDist, setMaxDist] = useState(0.5)
  const [threshold, setThreshold] = useState(0.95)
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      let resp
      if (tab === 'diskann') {
        resp = await db.actuate('diskann_search', { table, query_text: queryText, k })
      } else if (tab === 'batch') {
        const queries = JSON.parse(queriesJson)
        resp = await db.actuate('batch_vector_search', { table, queries, k })
      } else if (tab === 'range') {
        resp = await db.actuate('vector_range_search', { table, query_text: queryText, max_distance: maxDist })
      } else if (tab === 'dedup') {
        resp = await db.actuate('dedup_vector', { table, threshold })
      }
      setResult(resp)
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  const currentTab = TABS.find((t) => t.id === tab)!

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Search className="h-5 w-5 text-accent" /> 向量工具集
      </h1>

      <div className="grid grid-cols-4 gap-3">
        {TABS.map((t) => (
          <button key={t.id} onClick={() => { setTab(t.id); setResult(null) }}
            className={`rounded-xl border p-4 text-left transition-colors ${
              tab === t.id ? 'border-accent bg-accent-dim' : 'border-border bg-bg-card hover:border-accent/50'
            }`}>
            <t.icon className={`mb-2 h-5 w-5 ${tab === t.id ? 'text-accent' : 'text-text-muted'}`} />
            <div className={`text-sm font-medium ${tab === t.id ? 'text-accent' : 'text-text-primary'}`}>{t.label}</div>
            <div className="text-[11px] text-text-muted">{t.desc}</div>
          </button>
        ))}
      </div>

      <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
        <h2 className="text-sm font-medium text-text-primary">{currentTab.label} 参数</h2>
        <div className="space-y-3">
          <div className="space-y-1">
            <label className="text-xs text-text-secondary">表名 *</label>
            <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="表名"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>

          {(tab === 'diskann' || tab === 'range') && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">查询文本 *</label>
              <textarea value={queryText} onChange={(e) => setQueryText(e.target.value)} rows={2}
                className="w-full rounded-lg border border-border bg-bg-panel p-3 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'batch' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">查询数组 (JSON)</label>
              <textarea value={queriesJson} onChange={(e) => setQueriesJson(e.target.value)} rows={4}
                className="w-full rounded-lg border border-border bg-bg-panel p-3 font-mono text-xs focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'diskann' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">Top-K</label>
              <input type="number" value={k} onChange={(e) => setK(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'batch' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">每条 Top-K</label>
              <input type="number" value={k} onChange={(e) => setK(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'range' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">最大距离 (cosine)</label>
              <input type="number" step="0.01" value={maxDist} onChange={(e) => setMaxDist(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}

          {tab === 'dedup' && (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">相似度阈值 (越高越严格)</label>
              <input type="number" step="0.01" min="0" max="1" value={threshold} onChange={(e) => setThreshold(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          )}
        </div>

        <button onClick={execute} disabled={busy || !table}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Search className="h-3.5 w-3.5" />}
          执行
        </button>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> 完成
          </h3>
          <pre className="mt-2 max-h-80 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}