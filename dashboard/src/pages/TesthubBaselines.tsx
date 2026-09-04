import { useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import { AlertCircle } from 'lucide-react'
import { dsqpSelectAll } from '../lib/dsqp'

/**
 * 测试中心 · 基线管理（plan42 §八 P5 第 2 页）
 *
 * baselines 表全貌：task × metric 基线值 / 样本数 / 7d 窗口 / 来源 run。
 * 基线由 testhub-report CLI `--update-baseline` 自动回写（7d 窗口中位数，样本下限 5），
 * 本页只读展示——不提供编辑（防手改绕过 min-samples 下限）。
 */

interface BaselineRow {
  task_name: string
  metric_name: string // 形如 Q1_median_ms
  median_value: number
  sample_count: number
  window_start_ts: number
  window_end_ts: number
  source_run_ids: string
}

function fmtTs(ts: number): string {
  if (!ts) return '—'
  return new Date(ts).toLocaleString()
}

function fmtNum(v: number): string {
  if (typeof v !== 'number' || Number.isNaN(v)) return '—'
  if (Math.abs(v) >= 1000) return v.toLocaleString(undefined, { maximumFractionDigits: 0 })
  return v.toFixed(1).replace(/\.0$/, '')
}

export default function TesthubBaselines() {
  const query = useQuery({
    queryKey: ['th-baselines'],
    queryFn: () => dsqpSelectAll<BaselineRow>('baselines'),
    retry: 1,
  })

  const rows = useMemo(() => {
    const arr = [...(query.data ?? [])]
    arr.sort((a, b) => {
      if (a.task_name !== b.task_name) return a.task_name.localeCompare(b.task_name)
      return a.metric_name.localeCompare(b.metric_name, undefined, { numeric: true })
    })
    return arr
  }, [query.data])

  const byTask = useMemo(() => {
    const m = new Map<string, BaselineRow[]>()
    for (const r of rows) {
      const arr = m.get(r.task_name)
      if (arr) arr.push(r)
      else m.set(r.task_name, [r])
    }
    return [...m.entries()]
  }, [rows])

  const lowSamples = rows.filter((r) => r.sample_count < 5).length

  if (query.isLoading) {
    return <div className="flex h-full items-center justify-center text-text-secondary">加载中...</div>
  }
  if (query.isError) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{(query.error as Error)?.message || 'testhub 取数失败'}</p>
          <button
            onClick={() => query.refetch()}
            className="mt-3 rounded bg-danger/20 px-4 py-1.5 text-xs text-danger hover:bg-danger/30"
          >
            重试
          </button>
        </div>
      </div>
    )
  }

  return (
    <div className="animate-fade-in space-y-6">
      <div className="flex items-center justify-between">
        <div>
          <h1 className="text-xl font-semibold text-text-primary">测试中心 · 基线管理</h1>
          <p className="mt-1 text-xs text-text-muted">
            testhub-report CLI 自动回写（7 天窗口中位数，样本下限 5）——本页只读，不提供手改
          </p>
        </div>
        <button
          onClick={() => query.refetch()}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* 概要 */}
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        {[
          { label: '任务数', value: String(byTask.length) },
          { label: '基线条目', value: String(rows.length) },
          { label: '最新窗口结束', value: rows.length ? fmtTs(Math.max(...rows.map((r) => r.window_end_ts || 0))) : '—' },
          { label: '样本不足(<5)', value: String(lowSamples), danger: lowSamples > 0 },
        ].map((c) => (
          <div key={c.label} className="rounded-xl border border-border bg-bg-card p-5">
            <span className="text-xs text-text-muted">{c.label}</span>
            <p className={`mt-3 text-lg font-bold ${c.danger ? 'text-warning' : 'text-text-primary'}`}>{c.value}</p>
          </div>
        ))}
      </div>

      {rows.length === 0 ? (
        <div className="rounded-xl border border-border bg-bg-card p-10 text-center text-sm text-text-muted">
          暂无基线——夜巡 tpch 任务跑满样本下限（5 轮）后由 CLI 自动回写
        </div>
      ) : (
        byTask.map(([task, taskRows]) => (
          <div key={task} className="rounded-xl border border-border bg-bg-card p-5">
            <div className="mb-3 flex items-center justify-between">
              <h2 className="text-sm font-medium text-text-primary">{task}</h2>
              <span className="text-xs text-text-muted">{taskRows.length} 条</span>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full text-left text-xs">
                <thead>
                  <tr className="border-b border-border text-text-muted">
                    <th className="px-2 py-2 font-medium">指标</th>
                    <th className="px-2 py-2 text-right font-medium">基线中位数</th>
                    <th className="px-2 py-2 text-right font-medium">样本数</th>
                    <th className="px-2 py-2 font-medium">窗口起</th>
                    <th className="px-2 py-2 font-medium">窗口止</th>
                    <th className="px-2 py-2 font-medium">来源 run（{Math.max(...taskRows.map((r) => (r.source_run_ids || '').split(',').length))} 轮）</th>
                  </tr>
                </thead>
                <tbody>
                  {taskRows.map((r) => (
                    <tr key={r.metric_name} className="border-b border-border/40 hover:bg-bg-hover/50">
                      <td className="px-2 py-1.5 font-mono text-text-secondary">{r.metric_name}</td>
                      <td className="px-2 py-1.5 text-right font-mono text-text-primary">{fmtNum(r.median_value)}</td>
                      <td className={`px-2 py-1.5 text-right font-mono ${r.sample_count < 5 ? 'text-warning' : 'text-text-secondary'}`}>
                        {r.sample_count}
                      </td>
                      <td className="px-2 py-1.5 text-text-muted">{fmtTs(r.window_start_ts)}</td>
                      <td className="px-2 py-1.5 text-text-muted">{fmtTs(r.window_end_ts)}</td>
                      <td className="max-w-md px-2 py-1.5">
                        <span className="block truncate font-mono text-[10px] text-text-muted" title={r.source_run_ids}>
                          {(r.source_run_ids || '').split(',').map((s) => s.slice(0, 19)).join(' · ')}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        ))
      )}
    </div>
  )
}
