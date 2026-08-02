import { useState } from 'react'
import { Eye, Plus, Trash2, Play, Loader2, CheckCircle, Layers } from 'lucide-react'
import { db } from '../lib/api'

export default function Views() {
  const [viewName, setViewName] = useState('')
  const [baseTable, setBaseTable] = useState('')
  const [viewFields, setViewFields] = useState('')
  const [viewFilters, setViewFilters] = useState('')
  const [queryView, setQueryView] = useState('')
  const [dropView, setDropView] = useState('')

  const [busy, setBusy] = useState('')
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function createView() {
    setBusy('create')
    setResult(null)
    setError('')
    try {
      let filters: any = undefined
      if (viewFilters.trim()) {
        try { filters = JSON.parse(viewFilters) } catch { filters = { match: viewFilters } }
      }
      const resp = await db.actuate('create_view', {
        table: baseTable,
        view_name: viewName,
        fields: viewFields.trim() ? viewFields.split(',').map((s) => s.trim()) : undefined,
        filters,
      })
      setResult({ type: 'create_view', ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy('') }
  }

  async function queryViewFn() {
    setBusy('query')
    setResult(null)
    setError('')
    try {
      const resp = await db.actuate('query_view', { view_name: queryView })
      setResult({ type: 'query_view', ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy('') }
  }

  async function dropViewFn() {
    setBusy('drop')
    setResult(null)
    setError('')
    try {
      const resp = await db.actuate('drop_view', { view_name: dropView })
      setResult({ type: 'drop_view', ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy('') }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Eye className="h-5 w-5 text-accent" /> 视图管理
      </h1>

      <div className="grid grid-cols-2 gap-4">
        {/* 创建视图 */}
        <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Plus className="h-4 w-4 text-success" /> 创建视图
          </h2>
          <div className="space-y-2">
            <input value={viewName} onChange={(e) => setViewName(e.target.value)} placeholder="视图名称"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            <input value={baseTable} onChange={(e) => setBaseTable(e.target.value)} placeholder="基础表"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            <input value={viewFields} onChange={(e) => setViewFields(e.target.value)} placeholder="字段（逗号分隔，留空=全部）"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            <input value={viewFilters} onChange={(e) => setViewFilters(e.target.value)} placeholder="过滤条件（JSON 或 key=value）"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>
          <button onClick={createView} disabled={busy === 'create' || !viewName || !baseTable}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {busy === 'create' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Plus className="h-3.5 w-3.5" />}
            创建
          </button>
        </div>

        {/* 查询 / 删除 */}
        <div className="space-y-4">
          <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <Layers className="h-4 w-4 text-accent" /> 查询视图
            </h2>
            <div className="flex gap-2">
              <input value={queryView} onChange={(e) => setQueryView(e.target.value)} placeholder="视图名称"
                className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              <button onClick={queryViewFn} disabled={busy === 'query' || !queryView}
                className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
                {busy === 'query' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                查询
              </button>
            </div>
          </div>

          <div className="space-y-3 rounded-xl border border-danger/30 bg-danger/5 p-5">
            <h2 className="flex items-center gap-2 text-sm font-medium text-danger">
              <Trash2 className="h-4 w-4" /> 删除视图
            </h2>
            <div className="flex gap-2">
              <input value={dropView} onChange={(e) => setDropView(e.target.value)} placeholder="视图名称"
                className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              <button onClick={dropViewFn} disabled={busy === 'drop' || !dropView}
                className="flex items-center gap-1.5 rounded-lg bg-danger px-4 py-2 text-xs text-white hover:bg-danger/80 disabled:opacity-40">
                {busy === 'drop' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Trash2 className="h-3.5 w-3.5" />}
                删除
              </button>
            </div>
          </div>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> 操作完成
          </h3>
          <pre className="mt-2 max-h-60 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}