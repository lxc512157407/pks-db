import { useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Database, Plus, Trash2, RefreshCw, Loader2, ChevronDown, ChevronRight, Key, Lock, EyeOff, Search, Sparkles } from 'lucide-react'
import { db, type TableSchema } from '../lib/dsqp'
import { saveSchemaCache, getSchemaCacheStale, invalidateSchemaCache } from '../lib/localdb'

export default function Tables() {
  // 服务端状态走 useQuery（plan31 3.3）；离线兜底保留 localdb 的 TTL 契约
  //（react-query 缓存无 TTL 语义标注，schema 的"离线过期"提示仍靠 cachedAt）。
  const queryClient = useQueryClient()
  const schemaQuery = useQuery({
    queryKey: ['table-schemas'],
    queryFn: async () => {
      try {
        const resp = await db.tableSchemas()
        const tables = resp?.tables || []
        saveSchemaCache(tables) // 写穿透（新鲜度契约：成功即刷新本地副本）
        return { tables: tables as TableSchema[], offlineAt: null as number | null }
      } catch (e: any) {
        // 失败回退 IndexedDB 兜底（带 TTL；过期抛原错误）
        const cached = await getSchemaCacheStale()
        if (cached) return { tables: (cached.tables as TableSchema[]) || [], offlineAt: cached.cachedAt }
        throw e
      }
    },
  })
  const schemas = schemaQuery.data?.tables || []
  const offlineAt = schemaQuery.data?.offlineAt ?? null
  const loading = schemaQuery.isPending
  const [expanded, setExpanded] = useState<string | null>(null)
  const [showCreate, setShowCreate] = useState(false)
  const [newTableName, setNewTableName] = useState('')
  const [newFields, setNewFields] = useState('id:i64, name:string')
  const [error, setError] = useState('')

  function refresh() {
    schemaQuery.refetch()
  }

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
      invalidateSchemaCache()
      queryClient.invalidateQueries({ queryKey: ['table-schemas'] })
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function drop(name: string) {
    if (!confirm(`确认删除表 "${name}"？该操作不可恢复（含持久化数据）。`)) return
    try {
      await db.dropTable(name)
      if (expanded === name) setExpanded(null)
      invalidateSchemaCache()
      queryClient.invalidateQueries({ queryKey: ['table-schemas'] })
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
      {offlineAt && (
        <p className="rounded-lg border border-border bg-bg-card px-3 py-2 text-xs text-text-muted">
          服务端不可达，正在显示离线缓存（{new Date(offlineAt).toLocaleString()}）——结构可能过期
        </p>
      )}

      <div className="rounded-xl border border-border bg-bg-card">
        {loading ? (
          <div className="flex items-center justify-center py-12"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
        ) : schemas.length === 0 ? (
          <p className="py-12 text-center text-sm text-text-muted">暂无表</p>
        ) : (
          <div className="divide-y divide-border">
            {schemas.map((t) => (
              <div key={t.name}>
                <div className="flex items-center justify-between px-4 py-3 hover:bg-bg-hover">
                  <button className="flex flex-1 items-center gap-2 text-left" onClick={() => setExpanded(expanded === t.name ? null : t.name)}>
                    {expanded === t.name
                      ? <ChevronDown className="h-4 w-4 text-text-muted" />
                      : <ChevronRight className="h-4 w-4 text-text-muted" />}
                    <Database className="h-4 w-4 text-accent" />
                    <span className="text-sm text-text-primary">{t.name}</span>
                    <span className="text-xs text-text-muted">{t.fields.length} 字段</span>
                    {t.primary_key && (
                      <span className="rounded bg-accent/10 px-1.5 py-0.5 text-[10px] text-accent">PK: {t.primary_key}</span>
                    )}
                  </button>
                  <button onClick={() => drop(t.name)} className="rounded p-1 text-text-muted hover:bg-bg-panel hover:text-danger transition-colors" title="删表">
                    <Trash2 className="h-4 w-4" />
                  </button>
                </div>
                {expanded === t.name && (
                  <div className="border-t border-border/50 bg-bg-panel/50 px-4 py-3">
                    {t.fields.length === 0 ? (
                      <p className="text-xs text-text-muted">无字段信息（表可能由旧版本创建）</p>
                    ) : (
                      <table className="w-full text-xs">
                        <thead>
                          <tr className="text-left text-text-muted">
                            <th className="py-1 pr-4 font-medium">字段</th>
                            <th className="py-1 pr-4 font-medium">类型</th>
                            <th className="py-1 pr-4 font-medium">属性</th>
                          </tr>
                        </thead>
                        <tbody>
                          {t.fields.map((f) => (
                            <tr key={f.name} className="border-t border-border/30">
                              <td className="py-1.5 pr-4 font-mono text-text-primary">{f.name}</td>
                              <td className="py-1.5 pr-4 font-mono text-text-secondary">{f.type}</td>
                              <td className="flex flex-wrap gap-1 py-1.5">
                                {f.primary_key && <span className="flex items-center gap-0.5 rounded bg-accent/10 px-1.5 py-0.5 text-[10px] text-accent"><Key className="h-2.5 w-2.5" />PK</span>}
                                {!f.nullable && <span className="rounded bg-border/60 px-1.5 py-0.5 text-[10px] text-text-secondary">NOT NULL</span>}
                                {f.sensitive && <span className="flex items-center gap-0.5 rounded bg-danger/10 px-1.5 py-0.5 text-[10px] text-danger"><Lock className="h-2.5 w-2.5" />敏感</span>}
                                {f.hidden && <span className="flex items-center gap-0.5 rounded bg-border px-1.5 py-0.5 text-[10px] text-text-muted"><EyeOff className="h-2.5 w-2.5" />隐藏</span>}
                                {f.indexed && <span className="flex items-center gap-0.5 rounded bg-success/10 px-1.5 py-0.5 text-[10px] text-success"><Search className="h-2.5 w-2.5" />索引</span>}
                                {f.embed && <span className="flex items-center gap-0.5 rounded bg-purple-500/10 px-1.5 py-0.5 text-[10px] text-purple-400"><Sparkles className="h-2.5 w-2.5" />Embed</span>}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    )}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
