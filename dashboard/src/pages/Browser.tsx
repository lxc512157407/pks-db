import { useState, useEffect } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Database, ChevronLeft, ChevronRight, RefreshCw, Loader2, Plus, Pencil, Trash2, X, Check } from 'lucide-react'
import { db } from '../lib/api'

const PAGE_SIZE = 20

export default function Browser() {
  const [table, setTable] = useState('')
  const [rows, setRows] = useState<any[]>([])
  const [total, setTotal] = useState(0)
  const [page, setPage] = useState(0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [insertData, setInsertData] = useState('{"id":1,"name":"new"}')
  const [showInsert, setShowInsert] = useState(false)

  // 行内编辑：editing = 行索引；edits = 该行 {列: 新值 JSON 文本}
  const [editing, setEditing] = useState<number | null>(null)
  const [edits, setEdits] = useState<Record<string, string>>({})

  // 表清单走 useQuery（plan31 3.3）：与 Tables 页共享 ['table-schemas'] 族
  // 之外的轻量键 ['table-list']，DDL 后靠手动刷新/切页失效。
  const tablesQuery = useQuery({
    queryKey: ['table-list'],
    queryFn: () => db.listTables().then((r) => (r?.tables || []) as string[]),
  })
  const tables = tablesQuery.data || []

  useEffect(() => {
    if (!table && tables.length) setTable(tables[0])
  }, [tables])

  async function loadTables() {
    tablesQuery.refetch()
  }

  async function loadData() {
    if (!table) return
    setLoading(true)
    setEditing(null)
    try {
      const resp = await db.select(table, { limit: PAGE_SIZE, offset: page * PAGE_SIZE })
      setRows(resp?.data || [])
      setTotal(resp?.total ?? resp?.data?.length ?? 0)
      setError('')
    } catch (e: any) { setError(e.message) } finally { setLoading(false) }
  }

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

  /** 行主键过滤器：取 id 列（无 id 用首列）。update/delete 必须带 filters（后端安全门）。 */
  function rowFilter(row: any, pkColumn: string): Record<string, any> {
    return { [pkColumn]: row[pkColumn] }
  }

  function startEdit(i: number, row: any) {
    setEditing(i)
    // 把整行值转成 JSON 文本进入编辑态（null 保持 "null" 字面量由 parse 还原）
    const init: Record<string, string> = {}
    for (const c of Object.keys(row)) init[c] = JSON.stringify(row[c]) ?? 'null'
    setEdits(init)
  }

  async function saveEdit(row: any) {
    if (!table) return
    const columns = Object.keys(row)
    const pk = columns.includes('id') ? 'id' : columns[0]
    const data: Record<string, any> = {}
    for (const [c, text] of Object.entries(edits)) {
      try {
        const parsed = JSON.parse(text)
        // 只提交变化字段（JSON 文本对比值的序列化）
        if (JSON.stringify(parsed) !== JSON.stringify(row[c])) data[c] = parsed
      } catch {
        setError(`字段 ${c} 不是合法 JSON：${text}`)
        return
      }
    }
    if (Object.keys(data).length === 0) {
      setEditing(null)
      setNotice('无字段变更')
      return
    }
    try {
      await db.update(table, data, rowFilter(row, pk))
      setEditing(null)
      setNotice(`已更新 ${Object.keys(data).length} 个字段`)
      loadData()
    } catch (e: any) { setError(e.message) }
  }

  async function deleteRow(row: any) {
    if (!table) return
    const columns = Object.keys(row)
    const pk = columns.includes('id') ? 'id' : columns[0]
    if (!confirm(`确认删除该行（${pk}=${JSON.stringify(row[pk])}）？`)) return
    try {
      await db.delete(table, rowFilter(row, pk))
      setNotice('已删除 1 行')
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
          <button onClick={() => { loadTables(); loadData() }} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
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
      {notice && (
        <p className="flex items-center justify-between rounded-lg border border-success/30 bg-success/5 px-3 py-2 text-sm text-success">
          {notice}
          <button onClick={() => setNotice('')} className="text-text-muted hover:text-text-primary"><X className="h-3.5 w-3.5" /></button>
        </p>
      )}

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
                  <th className="w-24 px-3 py-2 text-right font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row, i) => (
                  <tr key={i} className={`border-b border-border/50 hover:bg-bg-hover ${editing === i ? 'bg-accent/5' : ''}`}>
                    {columns.map((c) => (
                      <td key={c} className="px-3 py-2 font-mono text-xs text-text-primary">
                        {editing === i ? (
                          <input
                            value={edits[c] ?? ''}
                            onChange={(e) => setEdits({ ...edits, [c]: e.target.value })}
                            className="w-full min-w-24 rounded border border-border bg-bg-panel px-1.5 py-0.5 font-mono text-xs focus:border-accent focus:outline-none"
                          />
                        ) : row[c] === null ? (
                          <span className="text-text-muted">null</span>
                        ) : (
                          String(row[c])
                        )}
                      </td>
                    ))}
                    <td className="px-3 py-2 text-right">
                      {editing === i ? (
                        <div className="flex justify-end gap-1">
                          <button onClick={() => saveEdit(row)} title="保存"
                            className="rounded p-1 text-success hover:bg-bg-panel">
                            <Check className="h-3.5 w-3.5" />
                          </button>
                          <button onClick={() => setEditing(null)} title="取消"
                            className="rounded p-1 text-text-muted hover:bg-bg-panel">
                            <X className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      ) : (
                        <div className="flex justify-end gap-1 opacity-0 transition-opacity hover:opacity-100 [.tr:hover_&]:opacity-100">
                          <button onClick={() => startEdit(i, row)} title="编辑行"
                            className="rounded p-1 text-text-muted hover:bg-bg-panel hover:text-accent">
                            <Pencil className="h-3.5 w-3.5" />
                          </button>
                          <button onClick={() => deleteRow(row)} title="删除行"
                            className="rounded p-1 text-text-muted hover:bg-bg-panel hover:text-danger">
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {/* 分页 */}
          <div className="flex items-center justify-between border-t border-border px-4 py-2">
            <span className="text-xs text-text-muted">
              第 {page + 1} / {totalPages || 1} 页{editing != null && ' ·（编辑中，翻页将丢弃未保存修改）'}
            </span>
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
