import { useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link, useParams } from 'react-router-dom'
import { AlertCircle, ArrowLeft } from 'lucide-react'
import { dsqpSelectAll } from '../lib/dsqp'

/**
 * 测试中心 · run 详情下钻（plan42 §八 P5 第 1 页）
 *
 * 从总览/趋势页点入：/testhub/run/:id
 * - test_runs 单行：状态/耗时/git/摘要卡片
 * - task_metrics 全量：该 run 的每条指标（case × metric × value）
 * - failures：该 run 的失败明细（kind 徽章 + detail 全文）
 */

interface TestRun {
  run_id: string
  task_name: string
  started_ts: number
  finished_ts: number
  status: string
  git_rev: string
  total: number
  passed: number
  failed: number
  duration_ms: number
  machine_tag: string
  summary: string
  artifact_path: string
}

interface MetricRow {
  run_id: string
  task_name: string
  case_name: string
  metric_name: string
  metric_value: number
  recorded_ts: number
}

interface FailureRow {
  run_id: string
  case_name: string
  kind: string
  detail: string
}

const STATUS_BADGE: Record<string, { label: string; cls: string }> = {
  success: { label: '通过', cls: 'text-success border-success/30 bg-success/10' },
  partial: { label: '部分通过', cls: 'text-warning border-warning/30 bg-warning/10' },
  failed: { label: '失败', cls: 'text-danger border-danger/30 bg-danger/10' },
}

function badge(status: string) {
  const b = STATUS_BADGE[status]
  if (b) return b
  return { label: status || '未知', cls: 'text-text-muted border-border bg-bg-panel' }
}

function fmtDur(ms: number): string {
  if (!ms || ms <= 0) return '—'
  const s = Math.round(ms / 1000)
  if (s < 90) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 90) return `${m}m${String(s % 60).padStart(2, '0')}s`
  return `${(m / 60).toFixed(1)}h`
}

function fmtNum(v: number): string {
  if (typeof v !== 'number' || Number.isNaN(v)) return '—'
  if (Math.abs(v) >= 1000) return v.toLocaleString(undefined, { maximumFractionDigits: 0 })
  if (Math.abs(v) >= 1) return v.toFixed(2).replace(/\.?0+$/, '')
  return v.toPrecision(3)
}

export default function TesthubRunDetail() {
  const { id = '' } = useParams()

  const runQuery = useQuery({
    queryKey: ['th-run', id],
    queryFn: () => dsqpSelectAll<TestRun>('test_runs', { run_id: id }),
    retry: 1,
  })
  const metricsQuery = useQuery({
    queryKey: ['th-run-metrics', id],
    queryFn: () => dsqpSelectAll<MetricRow>('task_metrics', { run_id: id }),
    retry: 1,
  })
  const failQuery = useQuery({
    queryKey: ['th-run-failures', id],
    queryFn: () => dsqpSelectAll<FailureRow>('failures', { run_id: id }),
    retry: false, // 表可能暂空
  })

  const run = runQuery.data?.[0]
  const metrics = useMemo(
    () => [...(metricsQuery.data ?? [])].sort((a, b) => a.case_name.localeCompare(b.case_name)),
    [metricsQuery.data],
  )
  const failures = failQuery.data ?? []

  // 同一 case 的多指标折叠展示：case_name → metrics[]
  // 注意：必须在所有条件 return 之前（Rules of Hooks）
  const byCase = useMemo(() => {
    const m = new Map<string, MetricRow[]>()
    for (const row of metrics) {
      const arr = m.get(row.case_name)
      if (arr) arr.push(row)
      else m.set(row.case_name, [row])
    }
    return [...m.entries()]
  }, [metrics])

  if (runQuery.isLoading) {
    return <div className="flex h-full items-center justify-center text-text-secondary">加载中...</div>
  }
  if (runQuery.isError) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{(runQuery.error as Error)?.message || 'testhub 取数失败'}</p>
          <button
            onClick={() => runQuery.refetch()}
            className="mt-3 rounded bg-danger/20 px-4 py-1.5 text-xs text-danger hover:bg-danger/30"
          >
            重试
          </button>
        </div>
      </div>
    )
  }
  if (!run) {
    return (
      <div className="space-y-4">
        <BackLink />
        <div className="rounded-xl border border-border bg-bg-card p-10 text-center text-sm text-text-muted">
          未找到 run：{id}
        </div>
      </div>
    )
  }

  const b = badge(run.status)

  return (
    <div className="animate-fade-in space-y-6">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-3">
          <Link
            to="/testhub"
            className="flex items-center gap-1 rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            总览
          </Link>
          <div>
            <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
              {run.task_name}
              <span className={`rounded border px-1.5 py-0.5 text-[10px] ${b.cls}`}>{b.label}</span>
            </h1>
            <p className="mt-1 font-mono text-xs text-text-muted">{run.run_id}</p>
          </div>
        </div>
        <button
          onClick={() => {
            runQuery.refetch()
            metricsQuery.refetch()
            failQuery.refetch()
          }}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* run 元信息 */}
      <div className="grid grid-cols-2 gap-4 md:grid-cols-3 lg:grid-cols-6">
        {[
          { label: '用例', value: `${run.passed}/${run.total} 通过` },
          { label: '失败数', value: String(run.failed), danger: run.failed > 0 },
          { label: '耗时', value: fmtDur(run.duration_ms) },
          { label: '开始', value: run.started_ts ? new Date(run.started_ts).toLocaleString() : '—' },
          { label: '结束', value: run.finished_ts ? new Date(run.finished_ts).toLocaleString() : '—' },
          { label: 'git', value: (run.git_rev || '').slice(0, 8) || '—', mono: true },
        ].map((c) => (
          <div key={c.label} className="rounded-xl border border-border bg-bg-card p-4">
            <span className="text-xs text-text-muted">{c.label}</span>
            <p className={`mt-2 text-sm font-semibold ${c.danger ? 'text-danger' : 'text-text-primary'} ${c.mono ? 'font-mono' : ''}`}>
              {c.value}
            </p>
          </div>
        ))}
      </div>

      {run.summary && (
        <div className="rounded-xl border border-border bg-bg-card p-4">
          <span className="text-xs text-text-muted">摘要</span>
          <p className="mt-1.5 whitespace-pre-wrap text-sm text-text-secondary">{run.summary}</p>
          {run.artifact_path && (
            <p className="mt-2 font-mono text-[11px] text-text-muted">artifact: {run.artifact_path}</p>
          )}
        </div>
      )}

      {/* 失败明细（有才显示） */}
      {failures.length > 0 && (
        <div className="rounded-xl border border-danger/30 bg-bg-card p-5">
          <h2 className="mb-3 flex items-center gap-2 text-sm font-medium text-danger">
            失败明细
            <span className="rounded border border-danger/30 bg-danger/10 px-1.5 py-0.5 text-[10px]">
              {failures.length} 条
            </span>
          </h2>
          <div className="space-y-2">
            {failures.map((f, i) => (
              <div key={`${f.case_name}-${i}`} className="rounded-lg border border-border/60 bg-bg-panel px-3 py-2 text-xs">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="rounded bg-danger/15 px-1.5 py-0.5 text-[10px] text-danger">{f.kind || 'unknown'}</span>
                  <span className="font-semibold text-text-primary">{f.case_name}</span>
                </div>
                {f.detail && (
                  <pre className="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap break-all text-[11px] leading-relaxed text-text-muted">
                    {f.detail}
                  </pre>
                )}
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 指标明细 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-medium text-text-primary">指标明细</h2>
          <span className="text-xs text-text-muted">{metrics.length} 条 · {byCase.length} 用例</span>
        </div>
        {metricsQuery.isLoading ? (
          <p className="py-6 text-center text-sm text-text-muted">加载中...</p>
        ) : byCase.length === 0 ? (
          <p className="py-6 text-center text-sm text-text-muted">本 run 无指标记录</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="px-2 py-2 font-medium">用例</th>
                  <th className="px-2 py-2 font-medium">指标</th>
                  <th className="px-2 py-2 text-right font-medium">值</th>
                </tr>
              </thead>
              <tbody>
                {byCase.map(([caseName, rows]) =>
                  rows.map((row, i) => (
                    <tr key={`${caseName}-${row.metric_name}-${i}`} className="border-b border-border/40 hover:bg-bg-hover/50">
                      <td className="px-2 py-1.5 font-mono text-text-secondary">{i === 0 ? caseName : ''}</td>
                      <td className="px-2 py-1.5 text-text-secondary">{row.metric_name}</td>
                      <td className="px-2 py-1.5 text-right font-mono text-text-primary">{fmtNum(row.metric_value)}</td>
                    </tr>
                  )),
                )}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}

function BackLink() {
  return (
    <Link
      to="/testhub"
      className="inline-flex items-center gap-1 rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
    >
      <ArrowLeft className="h-3.5 w-3.5" />
      总览
    </Link>
  )
}
