import { useEffect, useState } from 'react'
import { Play, Loader2, History, Star, Download, Trash2, X } from 'lucide-react'
import { db, executeSql } from '../lib/api'
import Editor, { loader } from '@monaco-editor/react'
import {
  addHistory, getHistory, clearHistory,
  getFavorites, addFavorite, removeFavorite,
  saveSnapshot, getSnapshot, snapshotToCsv, downloadCsv,
  type QueryHistoryEntry,
} from '../lib/localdb'

// Monaco 默认从 jsdelivr CDN 动态拉取（@monaco-editor/loader paths.vs）——
// 离线/内网部署（dashboard 嵌入二进制就是这种场景）拉不到 CDN 时 Editor
// 挂起，连带 rpc 模式整棵子树交互失效。改为同源 /vs/ 路径（http_static
// 已随 dist 提供；构建侧把 monaco-editor/min/vs 拷进 public/vs）。
loader.config({ paths: { vs: '/vs' } })

const TOOLS = [
  { name: 'dsqp_execute', args: '{"operation":"query","table":"__audit_log","limit":10}', label: '查询' },
  { name: 'dsqp_execute', args: '{"operation":"query","table":"demo","query_text":"keyword","top_k":5}', label: '全文检索' },
  { name: 'dsqp_execute', args: '{"operation":"insert","table":"demo","data":{"id":1,"name":"test"}}', label: '插入' },
  { name: 'dsqp_execute', args: '{"operation":"memory","action":"remember","table":"memo","data":{"content":"note"}}', label: '记忆' },
]

const SQL_EXAMPLE = 'SELECT * FROM demo LIMIT 10;'
const HISTORY_MAX_SHOW = 30

export default function QueryEditor() {
  const [mode, setMode] = useState<'rpc' | 'sql'>('rpc')
  const [toolName, setToolName] = useState('dsqp_execute')
  const [argsStr, setArgsStr] = useState(TOOLS[0].args)
  const [sql, setSql] = useState(SQL_EXAMPLE)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [elapsed, setElapsed] = useState(0)

  // 历史/收藏（IndexedDB）
  const [panel, setPanel] = useState<'none' | 'history' | 'favorites'>('none')
  const [history, setHistory] = useState<QueryHistoryEntry[]>([])
  const [favorites, setFavorites] = useState<QueryHistoryEntry[]>([])
  const [lastSnapshotId, setLastSnapshotId] = useState<string | null>(null)

  async function refreshLists() {
    setHistory(await getHistory())
    setFavorites(await getFavorites())
  }

  useEffect(() => {
    refreshLists()
  }, [])

  function currentQueryText(): string {
    return mode === 'rpc' ? `${toolName} ${argsStr}` : sql
  }

  /** 从任意结果形状提取行数组（data 数组 / 数组 / 信封内数组）。 */
  function extractRows(r: any): any[] {
    if (Array.isArray(r)) return r
    if (Array.isArray(r?.data)) return r.data
    if (Array.isArray(r?.rows)) return r.rows
    return []
  }

  async function execute() {
    setLoading(true)
    setError('')
    setResult(null)
    const start = performance.now()
    let ok = false
    try {
      if (mode === 'rpc') {
        const args = JSON.parse(argsStr)
        const r = await db.rawCall(toolName, args)
        setResult(r)
        // 结果快照（CSV 导出源）：data 数组形状才有表格意义
        const rows = extractRows(r)
        if (rows.length > 0 && rows[0] && typeof rows[0] === 'object') {
          const columns = Object.keys(rows[0])
          const snap = await saveSnapshot({
            sql: currentQueryText(),
            columns,
            rows: rows.map((row) => columns.map((c) => row[c])),
          })
          setLastSnapshotId(snap.id)
        } else {
          setLastSnapshotId(null)
        }
      } else {
        const r = await executeSql(sql)
        setResult(r)
        const rows = extractRows(r)
        if (rows.length > 0 && rows[0] && typeof rows[0] === 'object') {
          const columns = Object.keys(rows[0])
          const snap = await saveSnapshot({
            sql: currentQueryText(),
            columns,
            rows: rows.map((row) => columns.map((c) => row[c])),
          })
          setLastSnapshotId(snap.id)
        } else {
          setLastSnapshotId(null)
        }
      }
      ok = true
    } catch (e: any) {
      setError(e.message)
      setLastSnapshotId(null)
    } finally {
      const dur = performance.now() - start
      setElapsed(dur)
      setLoading(false)
      // 历史落库（成功/失败都记，失败更有排障价值）；相邻去重在 addHistory 内
      const rows = extractRows(result)
      await addHistory({
        sql: currentQueryText(),
        rows: rows.length,
        durationMs: Math.round(dur),
        success: ok,
      })
      refreshLists()
    }
  }

  async function exportCsv() {
    if (!lastSnapshotId) return
    const snap = await getSnapshot(lastSnapshotId)
    if (!snap) return
    const ts = new Date().toISOString().slice(0, 19).replace(/[:T]/g, '-')
    downloadCsv(`query-result-${ts}.csv`, snapshotToCsv(snap))
  }

  async function toggleFavorite(entry: QueryHistoryEntry) {
    const exists = favorites.some((f) => f.sql === entry.sql)
    if (exists) {
      const fav = favorites.find((f) => f.sql === entry.sql)!
      await removeFavorite(fav.id)
    } else {
      await addFavorite({ sql: entry.sql })
    }
    refreshLists()
  }

  function recall(entry: QueryHistoryEntry) {
    // DSQP 工具调用格式 "toolName {json}" 可完整还原；SQL 直接还原
    if (entry.sql.startsWith('dsqp_execute ')) {
      setMode('rpc')
      setToolName('dsqp_execute')
      setArgsStr(entry.sql.slice('dsqp_execute '.length))
    } else if (/^[a-z_]+ \{/.test(entry.sql)) {
      const sp = entry.sql.indexOf(' ')
      setMode('rpc')
      setToolName(entry.sql.slice(0, sp))
      setArgsStr(entry.sql.slice(sp + 1))
    } else {
      setMode('sql')
      setSql(entry.sql)
    }
  }

  return (
    <div className="animate-fade-in flex h-full flex-col gap-4">
      <div className="flex items-center justify-between">
        <h1 className="text-xl font-semibold text-text-primary">查询编辑器</h1>
        <div className="flex items-center gap-3">
          <div className="flex rounded-lg border border-border bg-bg-card p-0.5">
            {(['rpc', 'sql'] as const).map((m) => (
              <button key={m} onClick={() => setMode(m)}
                className={`rounded px-3 py-1 text-xs uppercase transition-colors ${mode === m ? 'bg-accent text-white' : 'text-text-secondary hover:text-text-primary'}`}>
                {m === 'rpc' ? 'DSQP' : 'SQL'}
              </button>
            ))}
          </div>
          <button onClick={() => { setPanel(panel === 'history' ? 'none' : 'history'); refreshLists() }}
            title="查询历史（本地 IndexedDB）"
            className={`flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs transition-colors ${panel === 'history' ? 'border-accent text-accent' : 'border-border text-text-secondary hover:border-accent hover:text-accent'}`}>
            <History className="h-3.5 w-3.5" /> 历史 {history.length > 0 && `(${Math.min(history.length, HISTORY_MAX_SHOW)})`}
          </button>
          <button onClick={() => { setPanel(panel === 'favorites' ? 'none' : 'favorites'); refreshLists() }}
            title="收藏"
            className={`flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs transition-colors ${panel === 'favorites' ? 'border-accent text-accent' : 'border-border text-text-secondary hover:border-accent hover:text-accent'}`}>
            <Star className="h-3.5 w-3.5" /> 收藏 {favorites.length > 0 && `(${favorites.length})`}
          </button>
          <button onClick={execute} disabled={loading}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white transition-colors hover:bg-accent-hover disabled:opacity-40">
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 执行
          </button>
        </div>
      </div>

      {mode === 'rpc' && (
        <div className="flex flex-wrap gap-2">
          {TOOLS.map((t) => (
            <button key={t.label} onClick={() => { setToolName(t.name); setArgsStr(t.args); }}
              className="rounded-lg border border-border bg-bg-card px-2.5 py-1 text-xs text-text-secondary transition-colors hover:border-accent hover:text-accent">
              {t.label}
            </button>
          ))}
        </div>
      )}

      {(panel === 'history' || panel === 'favorites') && (
        <div className="flex max-h-52 flex-col overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="flex items-center justify-between border-b border-border px-4 py-2">
            <span className="text-xs text-text-muted">
              {panel === 'history' ? '查询历史（本地，相邻去重）' : '收藏片段'}
            </span>
            <div className="flex items-center gap-2">
              {panel === 'history' && history.length > 0 && (
                <button onClick={async () => { await clearHistory(); refreshLists() }}
                  className="flex items-center gap-1 text-xs text-text-muted transition-colors hover:text-danger">
                  <Trash2 className="h-3 w-3" /> 清空
                </button>
              )}
              <button onClick={() => setPanel('none')} className="text-text-muted hover:text-text-primary">
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
          <div className="flex-1 overflow-auto">
            {(panel === 'history' ? history.slice(0, HISTORY_MAX_SHOW) : favorites).map((e) => (
              <div key={e.id} className="group flex items-center gap-2 border-b border-border/50 px-4 py-1.5 last:border-0">
                <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${e.success ? 'bg-success' : 'bg-danger'}`} />
                <button onClick={() => recall(e)} title="点击回填"
                  className="min-w-0 flex-1 truncate text-left font-mono text-xs text-text-secondary transition-colors hover:text-accent">
                  {e.sql}
                </button>
                {e.durationMs != null && (
                  <span className="shrink-0 text-xs text-text-muted">{e.durationMs}ms</span>
                )}
                <span className="shrink-0 text-xs text-text-muted">
                  {new Date(e.createdAt).toLocaleTimeString()}
                </span>
                <button onClick={() => toggleFavorite(e)} title="收藏/取消"
                  className={`shrink-0 ${favorites.some((f) => f.sql === e.sql) ? 'text-warning' : 'text-text-muted opacity-0 transition-opacity group-hover:opacity-100 hover:text-warning'}`}>
                  <Star className={`h-3 w-3 ${favorites.some((f) => f.sql === e.sql) ? 'fill-current' : ''}`} />
                </button>
              </div>
            ))}
            {(panel === 'history' ? history : favorites).length === 0 && (
              <p className="px-4 py-3 text-xs text-text-muted">暂无记录</p>
            )}
          </div>
        </div>
      )}

      <div className="grid flex-1 grid-cols-2 gap-4 overflow-hidden">
        <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">
            {mode === 'rpc' ? `工具: ${toolName}` : 'SQL'}
          </div>
          <div className="flex flex-1 flex-col overflow-hidden">
            {mode === 'rpc' ? (
              <>
                <input value={toolName} onChange={(e) => setToolName(e.target.value)} placeholder="operation 载荷（原生 DSQP）"
                  className="border-b border-border bg-transparent px-4 py-2 text-sm font-mono text-text-primary focus:outline-none" />
                <div className="flex-1">
                  <Editor
                    height="100%"
                    defaultLanguage="json"
                    value={argsStr}
                    onChange={(val) => setArgsStr(val ?? '')}
                    options={{
                      minimap: { enabled: false },
                      fontSize: 13,
                      lineNumbers: 'on',
                      scrollBeyondLastLine: false,
                      wordWrap: 'on',
                      padding: { top: 8, bottom: 8 },
                    }}
                  />
                </div>
              </>
            ) : (
              <Editor
                height="100%"
                defaultLanguage="sql"
                value={sql}
                onChange={(val) => setSql(val ?? '')}
                options={{
                  minimap: { enabled: false },
                  fontSize: 13,
                  lineNumbers: 'on',
                  scrollBeyondLastLine: false,
                  wordWrap: 'on',
                  padding: { top: 8, bottom: 8 },
                }}
              />
            )}
          </div>
        </div>

        <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="flex items-center justify-between border-b border-border px-4 py-2">
            <span className="text-xs text-text-muted">结果</span>
            <div className="flex items-center gap-3">
              {lastSnapshotId && (
                <button onClick={exportCsv} title="导出 CSV（本地快照源，不重查询）"
                  className="flex items-center gap-1 text-xs text-text-secondary transition-colors hover:text-accent">
                  <Download className="h-3 w-3" /> CSV
                </button>
              )}
              {elapsed > 0 && <span className="text-xs text-text-muted">{elapsed.toFixed(0)}ms</span>}
            </div>
          </div>
          <div className="flex-1 overflow-auto p-4">
            {error ? (
              <pre className="whitespace-pre-wrap font-mono text-sm text-danger">{error}</pre>
            ) : result != null ? (
              <pre className="whitespace-pre-wrap font-mono text-sm text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
            ) : (
              <p className="text-sm text-text-muted">点击"执行"运行查询</p>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
