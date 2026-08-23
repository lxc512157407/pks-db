import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Wrench, Play, Loader2, CheckCircle, Gauge, GitMerge, TrendingUp, BarChart3 } from 'lucide-react'
import { db } from '../lib/api'

const OPERATIONS = [
  {
    action: 'compact',
    label: '向量压缩',
    desc: '压缩 HNSW 索引，减少内存占用',
    icon: GitMerge,
    params: [{ key: 'table', label: '表名', required: true }],
  },
  {
    action: 'merge',
    label: '向量合并',
    desc: '合并多个向量段，优化查询性能',
    icon: GitMerge,
    params: [{ key: 'table', label: '表名', required: true }],
  },
  {
    action: 'alt_index',
    label: 'ALT-Index 构建',
    desc: '构建加速查找索引',
    icon: TrendingUp,
    params: [{ key: 'table', label: '表名', required: true }],
  },
  {
    action: 'camal_tune',
    label: 'CAMAL 调参',
    desc: '自动调优学习率参数',
    icon: Gauge,
    params: [{ key: 'table', label: '表名', required: true }, { key: 'lr', label: '学习率 (可选)', required: false }],
  },
] as const

export default function VectorIndex() {
  const [selected, setSelected] = useState<string>('compact')
  const [params, setParams] = useState<Record<string, string>>({})
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  const op = OPERATIONS.find((o) => o.action === selected)!

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      const args: Record<string, any> = { action: selected }
      for (const p of op.params) {
        if (params[p.key]) {
          args[p.key] = p.key === 'lr' ? Number(params[p.key]) : params[p.key]
        }
      }
      const resp = await db.actuate(selected, args)
      setResult(resp)
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  // 统计查询 useQuery 化（plan31 3.3）：两键独立，按钮触发 refetch（保留原手动语义，
  // 不开机自拉——维护统计只在需要时看）。
  const camalQuery = useQuery({
    queryKey: ['camal-status'],
    queryFn: () => db.actuate('camal_status'),
    enabled: false,
  })
  const altQuery = useQuery({
    queryKey: ['alt-stats'],
    queryFn: () => db.actuate('alt_stats', {}),
    enabled: false,
  })
  const statsLoading = camalQuery.isFetching || altQuery.isFetching
  const statsError = camalQuery.error?.message || altQuery.error?.message || ''
  const statsResult = camalQuery.data ?? altQuery.data ?? null

  function loadStats() {
    camalQuery.refetch()
  }
  function loadAltStats() {
    altQuery.refetch()
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Wrench className="h-5 w-5 text-accent" /> 向量索引维护
      </h1>

      {/* 操作选择 */}
      <div className="grid grid-cols-4 gap-3">
        {OPERATIONS.map((o) => (
          <button key={o.action} onClick={() => { setSelected(o.action); setResult(null) }}
            className={`rounded-xl border p-4 text-left transition-colors ${
              selected === o.action ? 'border-accent bg-accent-dim' : 'border-border bg-bg-card hover:border-accent/50'
            }`}>
            <o.icon className={`mb-2 h-5 w-5 ${selected === o.action ? 'text-accent' : 'text-text-muted'}`} />
            <div className={`text-sm font-medium ${selected === o.action ? 'text-accent' : 'text-text-primary'}`}>{o.label}</div>
            <div className="text-[11px] text-text-muted">{o.desc}</div>
          </button>
        ))}
      </div>

      {/* 参数输入 */}
      <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
        <h2 className="text-sm font-medium text-text-primary">{op.label} 参数</h2>
        <div className="grid grid-cols-2 gap-3">
          {op.params.map((p) => (
            <div key={p.key} className="space-y-1.5">
              <label className="text-xs text-text-secondary">{p.label}{p.required && <span className="text-danger"> *</span>}</label>
              <input value={params[p.key] || ''} onChange={(e) => setParams({ ...params, [p.key]: e.target.value })}
                placeholder={p.key}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          ))}
        </div>
        <button onClick={execute} disabled={busy || (op.params.some(p => p.required) && !op.params.every(p => !p.required || params[p.key]))}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
          执行 {op.label}
        </button>
      </div>

      {/* 统计查询 */}
      <div className="grid grid-cols-2 gap-4">
        <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
          <div className="flex items-center justify-between">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <Gauge className="h-4 w-4 text-accent" /> CAMAL 状态
            </h2>
            <button onClick={loadStats} disabled={busy || statsLoading} className="rounded border border-border px-2 py-1 text-[11px] text-text-secondary hover:bg-bg-hover">
              查询
            </button>
          </div>
          {statsError && <p className="text-xs text-danger">{statsError}</p>}
          {statsResult && (
            <pre className="max-h-40 overflow-auto rounded-lg bg-bg-base p-2 font-mono text-[10px] text-text-muted">{JSON.stringify(statsResult, null, 2)}</pre>
          )}
        </div>
        <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
          <div className="flex items-center justify-between">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <BarChart3 className="h-4 w-4 text-accent" /> ALT-Index 状态
            </h2>
            <button onClick={loadAltStats} disabled={busy || statsLoading} className="rounded border border-border px-2 py-1 text-[11px] text-text-secondary hover:bg-bg-hover">
              查询
            </button>
          </div>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> {op.label} 完成
          </h3>
          <pre className="mt-2 max-h-60 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}