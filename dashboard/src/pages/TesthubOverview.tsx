import { useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router-dom'
import { AlertCircle } from 'lucide-react'
import { dsqpSelectAll } from '../lib/dsqp'

/**
 * 测试中心 · 夜巡总览（plan42 §八 P4 第 1 页）
 *
 * 数据源：testhub 实例（DSQP 原生协议，page/page_size 分页）。
 * - test_runs：每任务取最近一次 run（run_id 内嵌日期，started_ts 排序）
 * - failures：失败台账（run_id 字符串序倒排 = 时间倒排），任务名经 run→task 映射还原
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

export default function TesthubOverview() {
  const runsQuery = useQuery({
    queryKey: ['th-runs'],
    queryFn: () => dsqpSelectAll<TestRun>('test_runs'),
    retry: 1,
  })
  const failQuery = useQuery({
    queryKey: ['th-failures'],
    queryFn: () => dsqpSelectAll<FailureRow>('failures'),
    retry: false, // 表可能暂空——不阻塞主面板
  })

  const runs = useMemo(
    () => [...(runsQuery.data ?? [])].sort((a, b) => (b.started_ts || 0) - (a.started_ts || 0)),
    [runsQuery.data],
  )

  // 每任务最近一次 run（runs 已按 started_ts 倒排）
  const latestByTask = useMemo(() => {
    const m = new Map<string, TestRun>()
    for (const r of runs) if (!m.has(r.task_name)) m.set(r.task_name, r)
    return [...m.values()].sort((a, b) => a.task_name.localeCompare(b.task_name))
  }, [runs])

  const taskByRun = useMemo(() => {
    const m = new Map<string, string>()
    for (const r of runs) m.set(r.run_id, r.task_name)
    return m
  }, [runs])

  // failures 无时间列：run_id 内嵌 ISO 日期前缀，字符串倒排即时间倒排
  const failureList = useMemo(
    () => [...(failQuery.data ?? [])].sort((a, b) => b.run_id.localeCompare(a.run_id)).slice(0, 30),
    [failQuery.data],
  )

  const lastTs = runs[0]?.started_ts ?? 0
  const sumTotal = latestByTask.reduce((s, r) => s + (r.total || 0), 0)
  const sumPassed = latestByTask.reduce((s, r) => s + (r.passed || 0), 0)
  const passRate = sumTotal > 0 ? (sumPassed / sumTotal) * 100 : null
  const failTotal = failQuery.data?.length ?? 0

  if (runsQuery.isLoading) {
    return (
      <div className="flex h-full items-center justify-center text-text-secondary">加载中...</div>
    )
  }

  if (runsQuery.isError) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{(runsQuery.error as Error)?.message || 'testhub 取数失败'}</p>
          <button
            onClick={() => runsQuery.refetch()}
            className="mt-3 rounded bg-danger/20 px-4 py-1.5 text-xs text-danger hover:bg-danger/30"
          >
            重试
          </button>
        </div>
      </div>
    )
  }

  const cards = [
    { label: '夜巡任务', value: String(latestByTask.length) },
    { label: '最新上报', value: lastTs ? new Date(lastTs).toLocaleString() : '—' },
    { label: '最新轮通过率', value: passRate != null ? `${passRate.toFixed(1)}%` : '—' },
    { label: '失败台账', value: String(failTotal), danger: failTotal > 0 },
  ]

  return (
    <div className="animate-fade-in space-y-6">
      <div className="flex items-center justify-between">
        <div>
          <h1 className="text-xl font-semibold text-text-primary">测试中心 · 夜巡总览</h1>
          <p className="mt-1 text-xs text-text-muted">
            数据源：testhub 实例（DSQP 原生协议）；原始事实源为夜巡 transcript，本页是可查询投影
          </p>
        </div>
        <button
          onClick={() => {
            runsQuery.refetch()
            failQuery.refetch()
          }}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* 概要卡片 */}
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        {cards.map((card) => (
          <div
            key={card.label}
            className="rounded-xl border border-border bg-bg-card p-5 transition-colors hover:border-border-light"
          >
            <span className="text-xs text-text-muted">{card.label}</span>
            <p className={`mt-3 text-2xl font-bold ${card.danger ? 'text-danger' : 'text-text-primary'}`}>
              {card.value}
            </p>
          </div>
        ))}
      </div>

      {/* 每任务最近一次 run */}
      {latestByTask.length === 0 ? (
        <div className="rounded-xl border border-border bg-bg-card p-10 text-center text-sm text-text-muted">
          暂无 run 记录——夜巡上报后（testhub-report CLI）此处出现数据
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
          {latestByTask.map((r) => {
            const b = badge(r.status)
            return (
              <div
                key={r.task_name}
                className="rounded-xl border border-border bg-bg-card p-5 transition-colors hover:border-border-light"
              >
                <div className="flex items-center justify-between">
                  <span className="text-sm font-semibold text-text-primary">{r.task_name}</span>
                  <span className={`rounded border px-1.5 py-0.5 text-[10px] ${b.cls}`}>{b.label}</span>
                </div>
                <div className="mt-3 space-y-1.5 text-xs">
                  <div className="flex justify-between">
                    <span className="text-text-muted">用例</span>
                    <span className="text-text-primary">
                      {r.passed}/{r.total} 通过
                      {r.failed > 0 && <span className="ml-2 text-danger">✗ {r.failed} 失败</span>}
                    </span>
                  </div>
                  <div className="flex justify-between">
                    <span className="text-text-muted">耗时</span>
                    <span className="text-text-primary">{fmtDur(r.duration_ms)}</span>
                  </div>
                  <div className="flex justify-between">
                    <span className="text-text-muted">开始</span>
                    <span className="text-text-secondary">
                      {r.started_ts ? new Date(r.started_ts).toLocaleString() : '—'}
                    </span>
                  </div>
                  <div className="flex justify-between">
                    <span className="text-text-muted">git</span>
                    <span className="font-mono text-text-secondary">{(r.git_rev || '').slice(0, 8) || '—'}</span>
                  </div>
                </div>
                <Link
                  to={`/testhub/run/${encodeURIComponent(r.run_id)}`}
                  className="mt-3 block truncate text-[11px] text-text-muted underline-offset-2 hover:text-accent hover:underline"
                  title={`查看 run 详情：${r.run_id}`}
                >
                  {r.run_id}
                </Link>
              </div>
            )
          })}
        </div>
      )}

      {/* 失败台账 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        <div className="mb-3 flex items-center justify-between">
          <h2 className="text-sm font-medium text-text-primary">失败台账（最近 30 条）</h2>
          {failTotal > 0 && (
            <span className="rounded border border-danger/30 bg-danger/10 px-1.5 py-0.5 text-[10px] text-danger">
              {failTotal} 条
            </span>
          )}
        </div>
        {failureList.length === 0 ? (
          <p className="py-6 text-center text-sm text-text-muted">无失败记录</p>
        ) : (
          <div className="space-y-2">
            {failureList.map((f, i) => (
              <div
                key={`${f.run_id}-${f.case_name}-${i}`}
                className="rounded-lg border border-border/60 bg-bg-panel px-3 py-2 text-xs"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="rounded bg-danger/15 px-1.5 py-0.5 text-[10px] text-danger">
                    {f.kind || 'unknown'}
                  </span>
                  <span className="font-semibold text-text-primary">{taskByRun.get(f.run_id) || '—'}</span>
                  <span className="text-text-secondary">{f.case_name}</span>
                  <span className="ml-auto font-mono text-[10px] text-text-muted">{f.run_id.slice(0, 19)}</span>
                </div>
                {f.detail && (
                  <p className="mt-1.5 line-clamp-2 text-text-muted" title={f.detail}>
                    {f.detail}
                  </p>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
