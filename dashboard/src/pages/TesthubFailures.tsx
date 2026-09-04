import { useMemo, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router-dom'
import { AlertCircle } from 'lucide-react'
import { dsqpSelectAll } from '../lib/dsqp'

/**
 * 测试中心 · 失败台账（plan42 §八 P5 第 3 页）
 *
 * failures 全量 + 过滤（kind / 任务 / 关键词）。run_id → 下钻页链接。
 * kind 语义：exec=任务命令非零退出 / parse=产物解析失败 / other=产物缺失等。
 */

interface TestRun {
  run_id: string
  task_name: string
  started_ts: number
}

interface FailureRow {
  run_id: string
  case_name: string
  kind: string
  detail: string
}

const KIND_BADGE: Record<string, { label: string; cls: string }> = {
  exec: { label: '命令失败', cls: 'text-danger bg-danger/15' },
  parse: { label: '解析失败', cls: 'text-warning bg-warning/15' },
  assert: { label: '断言失败', cls: 'text-danger bg-danger/15' },
  other: { label: '其他', cls: 'text-text-muted bg-bg-panel' },
}

function kindBadge(kind: string) {
  return KIND_BADGE[kind] ?? { label: kind || 'unknown', cls: 'text-text-muted bg-bg-panel' }
}

export default function TesthubFailures() {
  const failQuery = useQuery({
    queryKey: ['th-failures-all'],
    queryFn: () => dsqpSelectAll<FailureRow>('failures'),
    retry: 1,
  })
  const runsQuery = useQuery({
    queryKey: ['th-runs'],
    queryFn: () => dsqpSelectAll<TestRun>('test_runs'),
    retry: false, // 映射用途，失败不阻塞
  })

  const [kindFilter, setKindFilter] = useState<string>('')
  const [taskFilter, setTaskFilter] = useState<string>('')
  const [keyword, setKeyword] = useState<string>('')

  const taskByRun = useMemo(() => {
    const m = new Map<string, string>()
    for (const r of runsQuery.data ?? []) m.set(r.run_id, r.task_name)
    return m
  }, [runsQuery.data])

  // run_id 内嵌 ISO 日期前缀：字符串倒排即时间倒排
  const all = useMemo(
    () => [...(failQuery.data ?? [])].sort((a, b) => b.run_id.localeCompare(a.run_id)),
    [failQuery.data],
  )

  const kinds = useMemo(() => [...new Set(all.map((f) => f.kind || 'unknown'))].sort(), [all])
  const tasks = useMemo(() => [...new Set(all.map((f) => taskByRun.get(f.run_id) || '未知'))].sort(), [all, taskByRun])

  const filtered = useMemo(() => {
    const kw = keyword.trim().toLowerCase()
    return all.filter((f) => {
      if (kindFilter && (f.kind || 'unknown') !== kindFilter) return false
      const task = taskByRun.get(f.run_id) || '未知'
      if (taskFilter && task !== taskFilter) return false
      if (kw) {
        const hay = `${f.run_id} ${f.case_name} ${f.detail} ${task}`.toLowerCase()
        if (!hay.includes(kw)) return false
      }
      return true
    })
  }, [all, kindFilter, taskFilter, keyword, taskByRun])

  if (failQuery.isLoading) {
    return <div className="flex h-full items-center justify-center text-text-secondary">加载中...</div>
  }
  if (failQuery.isError) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{(failQuery.error as Error)?.message || 'testhub 取数失败'}</p>
          <button
            onClick={() => failQuery.refetch()}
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
          <h1 className="text-xl font-semibold text-text-primary">测试中心 · 失败台账</h1>
          <p className="mt-1 text-xs text-text-muted">
            exec=命令非零退出 / parse=产物解析失败 / assert=断言失败 / other=产物缺失等；原始事实源为夜巡 transcript
          </p>
        </div>
        <button
          onClick={() => failQuery.refetch()}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* 过滤器 */}
      <div className="flex flex-wrap items-center gap-2">
        <select
          value={kindFilter}
          onChange={(e) => setKindFilter(e.target.value)}
          className="rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-secondary"
        >
          <option value="">全部类型（{all.length}）</option>
          {kinds.map((k) => {
            const kb = kindBadge(k)
            const n = all.filter((f) => (f.kind || 'unknown') === k).length
            return (
              <option key={k} value={k}>
                {kb.label}（{n}）
              </option>
            )
          })}
        </select>
        <select
          value={taskFilter}
          onChange={(e) => setTaskFilter(e.target.value)}
          className="rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-secondary"
        >
          <option value="">全部任务</option>
          {tasks.map((t) => (
            <option key={t} value={t}>
              {t}
            </option>
          ))}
        </select>
        <input
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
          placeholder="搜索 run/case/detail…"
          className="min-w-48 flex-1 rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-secondary placeholder:text-text-muted focus:border-accent focus:outline-none"
        />
        {(kindFilter || taskFilter || keyword) && (
          <button
            onClick={() => {
              setKindFilter('')
              setTaskFilter('')
              setKeyword('')
            }}
            className="rounded-lg border border-border bg-bg-card px-2.5 py-1.5 text-xs text-text-muted hover:text-text-secondary"
          >
            清除
          </button>
        )}
        <span className="ml-auto text-xs text-text-muted">
          {filtered.length === all.length ? `共 ${all.length} 条` : `${filtered.length} / ${all.length} 条`}
        </span>
      </div>

      {/* 台账列表 */}
      {filtered.length === 0 ? (
        <div className="rounded-xl border border-border bg-bg-card p-10 text-center text-sm text-text-muted">
          {all.length === 0 ? '无失败记录' : '无匹配记录'}
        </div>
      ) : (
        <div className="space-y-2">
          {filtered.map((f, i) => {
            const kb = kindBadge(f.kind)
            const task = taskByRun.get(f.run_id) || '未知'
            return (
              <div key={`${f.run_id}-${f.case_name}-${i}`} className="rounded-xl border border-border bg-bg-card px-4 py-3 text-xs">
                <div className="flex flex-wrap items-center gap-2">
                  <span className={`rounded px-1.5 py-0.5 text-[10px] ${kb.cls}`}>{kb.label}</span>
                  <span className="font-semibold text-text-primary">{task}</span>
                  <span className="text-text-secondary">{f.case_name}</span>
                  <Link
                    to={`/testhub/run/${encodeURIComponent(f.run_id)}`}
                    className="ml-auto font-mono text-[10px] text-text-muted underline-offset-2 hover:text-accent hover:underline"
                  >
                    {f.run_id.slice(0, 19)} ↗
                  </Link>
                </div>
                {f.detail && (
                  <pre className="mt-1.5 max-h-32 overflow-auto whitespace-pre-wrap break-all text-[11px] leading-relaxed text-text-muted">
                    {f.detail}
                  </pre>
                )}
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
