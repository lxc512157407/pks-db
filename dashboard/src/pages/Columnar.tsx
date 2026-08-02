import { useState } from 'react'
import { BarChart3, Play, Loader2, CheckCircle, Plus, Filter, TrendingUp, Database, Settings2 } from 'lucide-react'
import { db } from '../lib/api'

/* ─── 列类型 ─── */
const COL_TYPES = [
  { value: 'int64', label: 'INT64', aliases: ['int64', 'i64'] },
  { value: 'float64', label: 'FLOAT64', aliases: ['float64', 'f64'] },
  { value: 'bool', label: 'BOOL', aliases: ['bool'] },
  { value: 'string', label: 'STRING', aliases: ['string'] },
]

/* ─── 过滤运算符 ─── */
const FILTER_OPS = [
  { value: '$eq', label: '= (等于)' },
  { value: '$ne', label: '!= (不等于)' },
  { value: '$gt', label: '> (大于)' },
  { value: '$gte', label: '>= (大于等于)' },
  { value: '$lt', label: '< (小于)' },
  { value: '$lte', label: '<= (小于等于)' },
]

/* ─── 聚合类型 ─── */
const AGG_TYPES = [
  { value: 'count', label: 'COUNT', desc: '行数（含 null）' },
  { value: 'count_non_null', label: 'COUNT NON-NULL', desc: '非空行数' },
  { value: 'sum', label: 'SUM', desc: '求和' },
  { value: 'avg', label: 'AVG', desc: '平均值' },
  { value: 'min', label: 'MIN', desc: '最小值' },
  { value: 'max', label: 'MAX', desc: '最大值' },
  { value: 'count_distinct', label: 'COUNT DISTINCT', desc: '去重计数' },
]

const TABS = [
  { id: 'create', label: '建表', icon: Plus },
  { id: 'scan', label: '扫描', icon: Database },
  { id: 'filter', label: '过滤', icon: Filter },
  { id: 'aggregate', label: '聚合', icon: TrendingUp },
] as const

interface ColDef { name: string; type: string; nullable: boolean }

export default function Columnar() {
  const [tab, setTab] = useState<string>('create')
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  // 建表
  const [tableName, setTableName] = useState('')
  const [columns, setColumns] = useState<ColDef[]>([
    { name: 'id', type: 'int64', nullable: false },
    { name: 'name', type: 'string', nullable: false },
  ])

  // 扫描 / 过滤 / 聚合
  const [queryTable, setQueryTable] = useState('')
  const [column, setColumn] = useState('')
  const [filterOp, setFilterOp] = useState('$eq')
  const [filterValue, setFilterValue] = useState('')
  const [aggType, setAggType] = useState('count')

  function addColumn() {
    setColumns([...columns, { name: '', type: 'string', nullable: true }])
  }
  function removeColumn(i: number) {
    setColumns(columns.filter((_, idx) => idx !== i))
  }
  function updateColumn(i: number, patch: Partial<ColDef>) {
    setColumns(columns.map((c, idx) => (idx === i ? { ...c, ...patch } : c)))
  }

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      if (tab === 'create') {
        if (!tableName.trim()) throw new Error('表名不能为空')
        const cols = columns.filter((c) => c.name.trim())
        if (cols.length === 0) throw new Error('至少需要一列')
        const resp = await db.actuate('columnar_create', {
          table: tableName.trim(),
          columns: cols.map((c) => ({ name: c.name, type: c.type, nullable: c.nullable })),
        })
        setResult(resp)
      } else if (tab === 'scan') {
        const resp = await db.dsqp('graph', { table: queryTable, column, action: 'columnar_scan' })
        setResult(resp)
      } else if (tab === 'filter') {
        let val: any = filterValue
        // 尝试解析为数字/布尔
        if (filterOp !== '$eq' || !isNaN(Number(filterValue))) val = Number(filterValue)
        else if (filterValue === 'true') val = true
        else if (filterValue === 'false') val = false
        const resp = await db.dsqp('graph', { table: queryTable, column, action: 'columnar_filter', filter_op: filterOp, filter_value: val })
        setResult(resp)
      } else if (tab === 'aggregate') {
        const resp = await db.dsqp('graph', { table: queryTable, column, action: 'columnar_aggregate', agg_type: aggType })
        setResult(resp)
      }
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <BarChart3 className="h-5 w-5 text-accent" /> 列式存储
        </h1>
        <div className="flex items-center gap-2 rounded-lg border border-border bg-bg-card px-3 py-1.5">
          <Settings2 className="h-3.5 w-3.5 text-accent" />
          <span className="text-xs text-text-muted">PAX 插件</span>
          <span className="rounded bg-success/20 px-1.5 py-0.5 text-[10px] text-success">enabled</span>
          <span className="text-[11px] text-text-muted">可在「配置管理」→ plugins 调整</span>
        </div>
      </div>

      {/* Tab */}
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

      {/* ═══ 建表 ═══ */}
      {tab === 'create' && (
        <div className="space-y-4 rounded-xl border border-border bg-bg-card p-5">
          <div className="space-y-1">
            <label className="text-xs text-text-secondary">列存表名 *</label>
            <input value={tableName} onChange={(e) => setTableName(e.target.value)} placeholder="analytics_events"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>

          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <label className="text-xs font-medium text-text-secondary">列定义</label>
              <button onClick={addColumn} className="flex items-center gap-1 rounded border border-border px-2 py-1 text-[11px] text-accent hover:bg-bg-hover">
                <Plus className="h-3 w-3" /> 添加列
              </button>
            </div>
            <div className="space-y-2">
              {columns.map((col, i) => (
                <div key={i} className="flex items-center gap-2">
                  <input value={col.name} onChange={(e) => updateColumn(i, { name: e.target.value })} placeholder="列名"
                    className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                  <select value={col.type} onChange={(e) => updateColumn(i, { type: e.target.value })}
                    className="w-28 rounded-lg border border-border bg-bg-panel px-2 py-2 text-sm focus:border-accent focus:outline-none">
                    {COL_TYPES.map((t) => <option key={t.value} value={t.value}>{t.label}</option>)}
                  </select>
                  <label className="flex items-center gap-1 text-xs text-text-secondary">
                    <input type="checkbox" checked={col.nullable} onChange={(e) => updateColumn(i, { nullable: e.target.checked })}
                      className="accent-accent" />
                    nullable
                  </label>
                  <button onClick={() => removeColumn(i)} className="rounded p-1 text-text-muted hover:text-danger">
                    ×
                  </button>
                </div>
              ))}
            </div>
          </div>

          {/* 类型说明 */}
          <div className="rounded-lg bg-bg-panel p-3 text-[11px] text-text-muted">
            <p className="mb-1 font-medium text-text-secondary">支持的数据类型（4 种）：</p>
            <div className="grid grid-cols-4 gap-2">
              {COL_TYPES.map((t) => (
                <div key={t.value} className="rounded bg-bg-base px-2 py-1">
                  <span className="font-mono text-accent">{t.label}</span>
                  <span className="ml-1">别名: {t.aliases.join(', ')}</span>
                </div>
              ))}
            </div>
            <p className="mt-2">底层 Zone Map + 自动编码（RLE / Dictionary / BitPacked / Plain）由系统自动管理。</p>
          </div>
        </div>
      )}

      {/* ═══ 扫描 / 过滤 / 聚合 共用表名+列名输入 ═══ */}
      {tab !== 'create' && (
        <div className="space-y-4 rounded-xl border border-border bg-bg-card p-5">
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">列存表名 *</label>
              <input value={queryTable} onChange={(e) => setQueryTable(e.target.value)} placeholder="analytics_events"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">列名 *</label>
              <input value={column} onChange={(e) => setColumn(e.target.value)} placeholder="column_name"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          </div>

          {/* 过滤参数 */}
          {tab === 'filter' && (
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">运算符</label>
                <select value={filterOp} onChange={(e) => setFilterOp(e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none">
                  {FILTER_OPS.map((op) => <option key={op.value} value={op.value}>{op.label}</option>)}
                </select>
              </div>
              <div className="space-y-1">
                <label className="text-xs text-text-secondary">目标值</label>
                <input value={filterValue} onChange={(e) => setFilterValue(e.target.value)} placeholder="如 100 或 hello"
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
            </div>
          )}

          {/* 聚合参数 */}
          {tab === 'aggregate' && (
            <div className="space-y-2">
              <label className="text-xs text-text-secondary">聚合类型</label>
              <div className="grid grid-cols-4 gap-2">
                {AGG_TYPES.map((a) => (
                  <button key={a.value} onClick={() => setAggType(a.value)}
                    className={`rounded-lg border p-2 text-center transition-colors ${
                      aggType === a.value ? 'border-accent bg-accent-dim' : 'border-border bg-bg-panel hover:border-accent/40'
                    }`}>
                    <div className={`text-xs font-medium ${aggType === a.value ? 'text-accent' : 'text-text-primary'}`}>{a.label}</div>
                    <div className="text-[10px] text-text-muted">{a.desc}</div>
                  </button>
                ))}
              </div>
            </div>
          )}

          {/* 扫描说明 */}
          {tab === 'scan' && (
            <div className="rounded-lg bg-bg-panel p-3 text-xs text-text-muted">
              扫描指定列的全部数据，返回 JSON 数组格式。Block 大小固定 1024 行，自动编码压缩。
            </div>
          )}
        </div>
      )}

      {/* 执行按钮 */}
      <button onClick={execute} disabled={busy}
        className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
        {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
        执行
      </button>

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