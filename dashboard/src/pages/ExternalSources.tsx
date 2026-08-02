import { useState, useEffect } from 'react'
import {
  Database,
  Loader2,
  CheckCircle,
  AlertTriangle,
  Plus,
  Trash2,
  RefreshCw,
  Zap,
  Search,
  CloudUpload,
} from 'lucide-react'
import { api, type ForeignLocalizationInfo } from '../lib/api'

type SourceType = 'csv' | 'parquet' | 'json' | 'postgres' | 'mysql' | 'sqlite' | 'generic'

export default function ExternalSources() {
  // 注册表单
  const [sourceId, setSourceId] = useState('')
  const [sourceType, setSourceType] = useState<SourceType>('csv')
  const [path, setPath] = useState('')
  const [connStr, setConnStr] = useState('')
  const [schema, setSchema] = useState('public')
  const [table, setTable] = useState('')

  // 列表 + 操作状态
  const [tables, setTables] = useState<ForeignLocalizationInfo[]>([])
  const [loading, setLoading] = useState(false)
  const [registering, setRegistering] = useState(false)
  const [error, setError] = useState('')
  const [success, setSuccess] = useState('')

  // 查询/本地化
  const [querySql, setQuerySql] = useState('')
  const [localizeTable, setLocalizeTable] = useState('')
  const [localizeCondition, setLocalizeCondition] = useState('1=1')
  const [queryResult, setQueryResult] = useState<any[] | null>(null)
  const [localizeStats, setLocalizeStats] = useState<any>(null)

  const isFile = sourceType === 'csv' || sourceType === 'parquet' || sourceType === 'json'

  async function loadList() {
    setLoading(true)
    setError('')
    try {
      const resp = await api.foreignStats()
      setTables(resp.data.tables || [])
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    loadList()
  }, [])

  async function register() {
    if (!sourceId.trim()) {
      setError('source_id 不能为空')
      return
    }
    setRegistering(true)
    setError('')
    setSuccess('')
    try {
      const kind: any = isFile
        ? { type: sourceType, path }
        : { type: sourceType, conn_str: connStr, schema, table }
      await api.foreignRegister({
        source_id: sourceId.trim(),
        source_table: isFile ? path : `${schema}.${table}`,
        kind,
      })
      setSuccess(`外部源 "${sourceId}" 注册成功`)
      setSourceId('')
      setPath('')
      setConnStr('')
      setTable('')
      await loadList()
    } catch (e: any) {
      setError(e.message)
    } finally {
      setRegistering(false)
    }
  }

  async function unregister(name: string) {
    setError('')
    setSuccess('')
    try {
      await api.foreignUnregister(name)
      setSuccess(`已注销外部源 "${name}"`)
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function localize() {
    if (!localizeTable.trim()) {
      setError('目标表名不能为空')
      return
    }
    setError('')
    setSuccess('')
    setLocalizeStats(null)
    try {
      const resp = await api.foreignLocalize({
        external_table: localizeTable.trim(),
        pks_table: localizeTable.trim(),
        condition: localizeCondition || '1=1',
      })
      setLocalizeStats(resp.data)
      setSuccess('本地化完成')
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function runQuery() {
    if (!querySql.trim()) return
    setError('')
    setSuccess('')
    setQueryResult(null)
    try {
      const resp = await api.foreignQuery({ sql: querySql })
      setQueryResult(resp.data.rows || [])
    } catch (e: any) {
      setError(e.message)
    }
  }

  const localizationPct = (t: ForeignLocalizationInfo) => {
    if (t.row_count <= 0) return 0
    return Math.min(100, Math.round((t.rows_copied / t.row_count) * 100))
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <CloudUpload className="h-5 w-5 text-accent" /> 外部数据源
      </h1>
      <p className="text-xs text-text-muted">
        注册外部数据源（CSV/Parquet/数据库），支持联邦查询（路径B）与按需本地化（路径A）。查询未本地化的外部表会自动触发后台按条件复制。
      </p>

      {error && (
        <div className="flex items-center gap-2 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          {error}
        </div>
      )}
      {success && (
        <div className="flex items-center gap-2 rounded-xl border border-success/30 bg-success/5 p-3 text-sm text-success">
          <CheckCircle className="h-4 w-4 shrink-0" />
          {success}
        </div>
      )}

      <div className="grid grid-cols-2 gap-4">
        {/* 注册区 */}
        <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Plus className="h-4 w-4 text-accent" /> 注册外部数据源
          </h2>

          <div className="space-y-1">
            <label className="text-xs text-text-secondary">数据源标识（source_id）*</label>
            <input
              value={sourceId}
              onChange={(e) => setSourceId(e.target.value)}
              placeholder="pg_orders"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
            />
          </div>

          <div className="space-y-1">
            <label className="text-xs text-text-secondary">类型</label>
            <select
              value={sourceType}
              onChange={(e) => setSourceType(e.target.value as SourceType)}
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
            >
              <option value="csv">CSV 文件</option>
              <option value="parquet">Parquet 文件</option>
              <option value="json">JSON 文件</option>
              <option value="postgres">PostgreSQL</option>
              <option value="mysql">MySQL</option>
              <option value="sqlite">SQLite</option>
              <option value="generic">通用（ODBC/JDBC）</option>
            </select>
          </div>

          {isFile ? (
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">文件路径（服务器路径）*</label>
              <input
                value={path}
                onChange={(e) => setPath(e.target.value)}
                placeholder="/data/orders.csv"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
          ) : (
            <>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">连接串 *</label>
                <input
                  value={connStr}
                  onChange={(e) => setConnStr(e.target.value)}
                  placeholder="postgres://user:pass@host:5432/db"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                />
              </div>
              <div className="grid grid-cols-2 gap-2">
                <div className="space-y-1">
                  <label className="text-xs text-text-secondary">Schema</label>
                  <input
                    value={schema}
                    onChange={(e) => setSchema(e.target.value)}
                    placeholder="public"
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-xs text-text-secondary">表名 *</label>
                  <input
                    value={table}
                    onChange={(e) => setTable(e.target.value)}
                    placeholder="orders"
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  />
                </div>
              </div>
            </>
          )}

          <button
            onClick={register}
            disabled={registering || !sourceId}
            className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            {registering ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Plus className="h-3.5 w-3.5" />}
            注册数据源
          </button>
        </div>

        {/* 本地化区 */}
        <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Zap className="h-4 w-4 text-accent" /> 手动本地化（路径A）
          </h2>
          <p className="text-[11px] text-text-muted">
            手动触发全量/条件复制到 PKS。查询未本地化外部表时后台会自动按 WHERE 条件复制。
          </p>

          <div className="space-y-1">
            <label className="text-xs text-text-secondary">外部表名 *</label>
            <input
              value={localizeTable}
              onChange={(e) => setLocalizeTable(e.target.value)}
              placeholder="pg_orders"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
            />
          </div>

          <div className="space-y-1">
            <label className="text-xs text-text-secondary">WHERE 条件</label>
            <input
              value={localizeCondition}
              onChange={(e) => setLocalizeCondition(e.target.value)}
              placeholder="1=1（全量）或 order_date >= '2024-01-01'"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
            />
          </div>

          <button
            onClick={localize}
            disabled={!localizeTable}
            className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            <Zap className="h-3.5 w-3.5" />
            执行本地化
          </button>

          {localizeStats && (
            <div className="rounded-lg border border-success/30 bg-success/5 p-3 text-xs">
              <div className="flex justify-between">
                <span className="text-text-muted">已复制行数</span>
                <span className="font-medium text-text-primary">{localizeStats.rows_copied.toLocaleString()}</span>
              </div>
              <div className="flex justify-between">
                <span className="text-text-muted">耗时</span>
                <span className="font-medium text-text-primary">{localizeStats.elapsed_secs.toFixed(2)}s</span>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* 已注册外部表列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <div className="flex items-center justify-between">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Database className="h-4 w-4 text-accent" /> 已注册外部表
          </h2>
          <button
            onClick={loadList}
            disabled={loading}
            className="flex items-center gap-1 text-xs text-accent hover:underline disabled:opacity-40"
          >
            {loading ? <Loader2 className="h-3 w-3 animate-spin" /> : <RefreshCw className="h-3 w-3" />}
            刷新
          </button>
        </div>

        {tables.length === 0 ? (
          <div className="text-xs text-text-muted italic py-4 text-center">
            暂无已注册的外部数据源
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">表名</th>
                  <th className="py-2 text-left font-medium">源</th>
                  <th className="py-2 text-left font-medium">状态</th>
                  <th className="py-2 text-left font-medium">本地化进度</th>
                  <th className="py-2 text-left font-medium">最后查询</th>
                  <th className="py-2 text-left font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {tables.map((t) => (
                  <tr key={t.name} className="border-b border-border/50">
                    <td className="py-2 text-text-primary">{t.name}</td>
                    <td className="py-2 text-text-muted font-mono">{t.source}</td>
                    <td className="py-2">
                      {t.localized ? (
                        <span className="rounded bg-success/10 px-1.5 py-0.5 text-[10px] text-success">
                          已本地化
                        </span>
                      ) : (
                        <span className="rounded bg-warning/10 px-1.5 py-0.5 text-[10px] text-warning">
                          联邦查询
                        </span>
                      )}
                    </td>
                    <td className="py-2">
                      <div className="flex items-center gap-1.5">
                        <div className="h-1.5 w-16 rounded-full bg-bg-hover">
                          <div
                            className="h-1.5 rounded-full bg-accent"
                            style={{ width: `${localizationPct(t)}%` }}
                          />
                        </div>
                        <span className="text-[10px] text-text-muted">
                          {t.rows_copied.toLocaleString()}/{t.row_count.toLocaleString()}
                        </span>
                      </div>
                    </td>
                    <td className="py-2 text-text-muted text-[10px]">
                      {t.last_query_at ? new Date(t.last_query_at).toLocaleString() : '-'}
                    </td>
                    <td className="py-2">
                      <button
                        onClick={() => unregister(t.name)}
                        title="注销"
                        className="rounded px-1.5 py-1 text-danger hover:bg-danger/5"
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 联邦查询区 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <Search className="h-4 w-4 text-accent" /> 联邦查询（路径B）
        </h2>
        <p className="text-[11px] text-text-muted">
          直接查询外部数据源。带 WHERE 条件的单表查询会自动触发后台按需本地化。
        </p>

        <textarea
          value={querySql}
          onChange={(e) => setQuerySql(e.target.value)}
          placeholder="SELECT * FROM pg_orders WHERE amount > 1000 LIMIT 10"
          rows={3}
          className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm font-mono focus:border-accent focus:outline-none"
        />

        <button
          onClick={runQuery}
          disabled={!querySql.trim()}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
        >
          <Search className="h-3.5 w-3.5" />
          执行查询
        </button>

        {queryResult && (
          <div className="overflow-x-auto">
            {queryResult.length === 0 ? (
              <div className="text-xs text-text-muted italic py-2">无结果</div>
            ) : (
              <table className="w-full text-xs">
                <thead>
                  <tr className="border-b border-border text-text-muted">
                    {Object.keys(queryResult[0]).map((col) => (
                      <th key={col} className="py-2 pr-4 text-left font-medium">
                        {col}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {queryResult.slice(0, 50).map((row, i) => (
                    <tr key={i} className="border-b border-border/50">
                      {Object.values(row).map((val: any, j) => (
                        <td key={j} className="py-1.5 pr-4 text-text-secondary">
                          {val === null ? <span className="text-text-muted italic">null</span> : String(val)}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        )}
      </div>
    </div>
  )
}
