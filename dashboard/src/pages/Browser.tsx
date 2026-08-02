import { useState, useEffect } from 'react'
import { Database, ChevronLeft, ChevronRight, RefreshCw, Loader2, Plus } from 'lucide-react'
import { db } from '../lib/api'

const PAGE_SIZE = 20

export default function Browser() {
  const [tables, setTables] = useState<string[]>([])
  const [table, setTable] = useState('')
  const [rows, setRows] = useState<any[]>([])
  const [total, setTotal] = useState(0)
  const [page, setPage] = useState(0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [insertData, setInsertData] = useState('{"id":1,"name":"new"}')
  const [showInsert, setShowInsert] = useState(false)

  async function loadTables() {
    try {
      const resp = await db.listTables()
      setTables(resp?.tables || [])
      if (!table && resp?.tables?.length) setTable(resp.tables[0])
    } catch (e: any) { setError(e.message) }
  }

  async function loadData() {
    if (!table) return
    setLoading(true)
    try {
      const resp = await db.select(table, { limit: PAGE_SIZE, offset: page * PAGE_SIZE })
      setRows(resp?.data || [])
      setTotal(resp?.total ?? resp?.data?.length ?? 0)
      setError('')
    } catch (e: any) { setError(e.message) } finally { setLoading(false) }
  }

  useEffect(() => { loadTables() }, [])
  useEffect(() => { if (table) loadData() }, [table, page])

  async function doInsert() {
    if (!table) return
    try {
      const data = JSON.parse(insertData)
      await db.insert(table, data)
      setShowInsert(false)
      setPage(0)
      loadData()
    } catch (e: any) { setError(e.message) }
  }

  const totalPages = Math.ceil(total / PAGE_SIZE)
  const columns = rows[0] ? Object.keys(rows[0]) : []

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Database className="h-5 w-5 text-accent" /> 数据浏览
        </h1>
        <div className="flex gap-2">
          <button onClick={loadData} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" /> 刷新
          </button>
          <button onClick={() => setShowInsert(!showInsert)} className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover">
            <Plus className="h-3 w-3" /> 插入
          </button>
        </div>
      </div>

      {/* 选表 */}
      <div className="flex items-center gap-3 rounded-xl border border-border bg-bg-card p-3">
        <span className="text-xs text-text-muted">表：</span>
        {tables.length === 0 ? (
          <span className="text-sm text-text-muted">暂无表（去表管理页创建）</span>
        ) : (
          <select value={table} onChange={(e) => { setTable(e.target.value); setPage(0) }}
            className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-sm text-text-primary focus:border-accent focus:outline-none">
            {tables.map((t) => <option key={t} value={t}>{t}</option>)}
          </select>
        )}
        <span className="text-xs text-text-muted">共 {total} 条</span>
      </div>

      {/* 插入表单 */}
      {showInsert && table && (
        <div className="animate-slide-up rounded-xl border border-border bg-bg-card p-4 space-y-2">
          <label className="text-xs text-text-muted">JSON 数据</label>
          <div className="flex gap-2">
            <textarea value={insertData} onChange={(e) => setInsertData(e.target.value)}
              className="flex-1 rounded-lg border border-border bg-bg-panel p-3 font-mono text-xs focus:border-accent focus:outline-none" rows={3} />
            <button onClick={doInsert} className="rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover">插入</button>
          </div>
        </div>
      )}

      {error && <p className="text-sm text-danger">{error}</p>}

      {/* 表格 */}
      {loading ? (
        <div className="flex h-64 items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
      ) : !table ? (
        <div className="rounded-xl border border-border bg-bg-card p-12 text-center text-sm text-text-muted">请选择一张表</div>
      ) : rows.length === 0 ? (
        <div className="rounded-xl border border-border bg-bg-card p-12 text-center text-sm text-text-muted">表中无数据</div>
      ) : (
        <div className="overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead>
                <tr className="border-b border-border bg-bg-panel text-left text-xs uppercase text-text-muted">
                  {columns.map((c) => (
                    <th key={c} className="px-3 py-2 font-medium">{c}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.map((row, i) => (
                  <tr key={i} className="border-b border-border/50 hover:bg-bg-hover">
                    {columns.map((c) => (
                      <td key={c} className="px-3 py-2 font-mono text-xs text-text-primary">
                        {row[c] === null ? <span className="text-text-muted">null</span> : String(row[c])}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {/* 分页 */}
          <div className="flex items-center justify-between border-t border-border px-4 py-2">
            <span className="text-xs text-text-muted">第 {page + 1} / {totalPages || 1} 页</span>
            <div className="flex gap-2">
              <button onClick={() => setPage(Math.max(0, page - 1))} disabled={page === 0}
                className="rounded p-1 text-text-secondary hover:bg-bg-hover disabled:opacity-30">
                <ChevronLeft className="h-4 w-4" />
              </button>
              <button onClick={() => setPage(Math.min(totalPages - 1, page + 1))} disabled={page >= totalPages - 1}
                className="rounded p-1 text-text-secondary hover:bg-bg-hover disabled:opacity-30">
                <ChevronRight className="h-4 w-4" />
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}