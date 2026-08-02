import { useState, useEffect } from 'react'
import { Database, Plus, Trash2, RefreshCw, Loader2 } from 'lucide-react'
import { db } from '../lib/api'

export default function Tables() {
  const [tables, setTables] = useState<string[]>([])
  const [loading, setLoading] = useState(true)
  const [showCreate, setShowCreate] = useState(false)
  const [newTableName, setNewTableName] = useState('')
  const [newFields, setNewFields] = useState('id:i64, name:string')
  const [error, setError] = useState('')

  async function refresh() {
    setLoading(true)
    try {
      const resp = await db.listTables()
      setTables(resp?.tables || [])
      setError('')
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => { refresh() }, [])

  async function create() {
    if (!newTableName.trim()) return
    const fields = newFields.split(',').map((s) => {
      const [name, type] = s.trim().split(':')
      return { name: name.trim(), field_type: type?.trim() || 'string' }
    })
    try {
      await db.createTable(newTableName.trim(), fields)
      setNewTableName('')
      setNewFields('id:i64, name:string')
      setShowCreate(false)
      refresh()
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function drop(name: string) {
    if (!confirm(`确认删除表 "${name}"？`)) return
    try {
      await db.dropTable(name)
      refresh()
    } catch (e: any) {
      setError(e.message)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="text-xl font-semibold text-text-primary">表管理</h1>
        <div className="flex gap-2">
          <button onClick={refresh} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" /> 刷新
          </button>
          <button onClick={() => setShowCreate(!showCreate)} className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover">
            <Plus className="h-3 w-3" /> 建表
          </button>
        </div>
      </div>

      {showCreate && (
        <div className="animate-slide-up rounded-xl border border-border bg-bg-card p-4 space-y-3">
          <div className="flex gap-3">
            <input value={newTableName} onChange={(e) => setNewTableName(e.target.value)} placeholder="表名" className="w-40 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
            <input value={newFields} onChange={(e) => setNewFields(e.target.value)} placeholder="字段: name:type, name:type" className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm font-mono text-text-primary focus:border-accent focus:outline-none" />
            <button onClick={create} className="rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover">创建</button>
          </div>
          <p className="text-xs text-text-muted">类型：i64 / f64 / string / bool / bytes。例如：id:i64, name:string</p>
        </div>
      )}

      {error && <p className="text-sm text-danger">{error}</p>}

      <div className="rounded-xl border border-border bg-bg-card">
        {loading ? (
          <div className="flex items-center justify-center py-12"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
        ) : tables.length === 0 ? (
          <p className="py-12 text-center text-sm text-text-muted">暂无表</p>
        ) : (
          <div className="divide-y divide-border">
            {tables.map((t) => (
              <div key={t} className="flex items-center justify-between px-4 py-3 hover:bg-bg-hover">
                <div className="flex items-center gap-2">
                  <Database className="h-4 w-4 text-accent" />
                  <span className="text-sm text-text-primary">{t}</span>
                </div>
                <button onClick={() => drop(t)} className="rounded p-1 text-text-muted hover:bg-bg-panel hover:text-danger transition-colors">
                  <Trash2 className="h-4 w-4" />
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}