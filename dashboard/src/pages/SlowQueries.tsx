import { useState, useEffect } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Gauge, RefreshCw, Trash2, Loader2 } from 'lucide-react'
import { api } from '../lib/api'
import type { SlowQueriesView } from '../lib/api'

/** 慢查询页（plan31 2.2）：环形日志快照 + 阈值联动热调。
 *
 * 数据源 GET /api/queries/slow（MonitoringSystem.slow_query_log，内存环形
 * 200 条，重启即清）；判定线与 PUT /api/monitoring 同一原子覆盖层，本页
 * 直接热调阈值即时改变入队判定。
 */
export default function SlowQueries() {
  // 服务端状态走 useQuery（plan31 3.3）；内存环形日志无持久化价值，
  // 但回放缓存可让刷新后先见上次快照（后台拉新覆盖），不传 persister: false。
  const queryClient = useQueryClient()
  const slowQuery = useQuery({
    queryKey: ['slow-queries'],
    queryFn: () => api.getSlowQueries().then((r) => r.data as SlowQueriesView),
  })
  const records = slowQuery.data?.records || []
  const totalSlowEver = slowQuery.data?.total_slow_ever || 0
  const loading = slowQuery.isFetching
  const error = slowQuery.error?.message || ''

  const [threshold, setThreshold] = useState(100)
  const [thresholdInput, setThresholdInput] = useState('100')
  const [savingThreshold, setSavingThreshold] = useState(false)
  const [saveError, setSaveError] = useState('')
  const [tableFilter, setTableFilter] = useState('')
  const [typeFilter, setTypeFilter] = useState('')

  useEffect(() => {
    const t = slowQuery.data?.slow_query_threshold_ms
    if (t) {
      setThreshold(t)
      setThresholdInput(String(t))
    }
  }, [slowQuery.data?.slow_query_threshold_ms])

  function load() {
    slowQuery.refetch()
  }

  async function saveThreshold() {
    const t = parseInt(thresholdInput, 10)
    if (!Number.isFinite(t) || t < 0) {
      setSaveError('阈值必须是非负整数（毫秒）')
      return
    }
    setSavingThreshold(true)
    setSaveError('')
    try {
      const r = await api.putMonitoring({ slow_query_threshold_ms: t })
      setThreshold(r.data?.slow_query_threshold_ms ?? t)
      // 阈值变了，入队判定线跟着变——联动刷新慢日志快照
      queryClient.invalidateQueries({ queryKey: ['slow-queries'] })
    } catch (e: any) {
      setSaveError(e.message)
    } finally {
      setSavingThreshold(false)
    }
  }

  async function clearLog() {
    if (!window.confirm('清空慢查询日志？（仅内存环形缓冲，不影响持久数据）')) return
    try {
      await api.clearSlowQueries()
      await slowQuery.refetch()
    } catch (e: any) {
      setSaveError(e.message)
    }
  }

  const filtered = records.filter((r) => {
    if (tableFilter && !r.table.toLowerCase().includes(tableFilter.toLowerCase())) return false
    if (typeFilter && !r.query_type.toLowerCase().includes(typeFilter.toLowerCase())) return false
    return true
  })

  function fmtTime(ms: number): string {
    if (!ms) return '—'
    return new Date(ms).toLocaleString()
  }

  function fmtLatency(us: number): string {
    if (us >= 1_000_000) return `${(us / 1_000_000).toFixed(2)} s`
    if (us >= 1_000) return `${(us / 1_000).toFixed(1)} ms`
    return `${us} µs`
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Gauge className="h-5 w-5 text-accent" />
          <h1 className="text-lg font-semibold text-text-primary">慢查询</h1>
        </div>
        <div className="flex items-center gap-2">
          <button
            onClick={load}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
          >
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />} 刷新
          </button>
          <button
            onClick={clearLog}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:text-danger"
          >
            <Trash2 className="h-3.5 w-3.5" /> 清空
          </button>
        </div>
      </div>

      {/* 阈值热调（A 类）：与慢查询入队判定实时联动 */}
      <div className="flex flex-wrap items-end gap-3 rounded-lg border border-border bg-bg-card p-3">
        <label className="space-y-1">
          <span className="text-xs text-text-muted">慢查询阈值（毫秒，≥ 此值入队；0 = 回落基线）</span>
          <div className="flex items-center gap-2">
            <input
              value={thresholdInput}
              onChange={(e) => setThresholdInput(e.target.value)}
              className="w-28 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-sm focus:border-accent focus:outline-none"
            />
            <button
              onClick={saveThreshold}
              disabled={savingThreshold}
              className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-50"
            >
              {savingThreshold ? '保存中…' : '应用'}
            </button>
          </div>
        </label>
        <div className="ml-auto flex items-center gap-4 text-xs text-text-muted">
          <span>当前生效阈值：<span className="text-text-primary">{threshold} ms</span></span>
          <span>保留条数：<span className="text-text-primary">{records.length} / 200</span></span>
          <span>累计慢查询：<span className="text-text-primary">{totalSlowEver}</span></span>
        </div>
      </div>

      {/* 过滤器 */}
      <div className="flex flex-wrap gap-3">
        <input
          value={tableFilter}
          onChange={(e) => setTableFilter(e.target.value)}
          placeholder="按表名过滤…"
          className="w-56 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-sm focus:border-accent focus:outline-none"
        />
        <input
          value={typeFilter}
          onChange={(e) => setTypeFilter(e.target.value)}
          placeholder="按操作类型过滤（select…）"
          className="w-56 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-sm focus:border-accent focus:outline-none"
        />
      </div>

      {(error || saveError) && <p className="text-xs text-danger">{error || saveError}</p>}

      <div className="overflow-hidden rounded-lg border border-border">
        <table className="w-full text-left text-sm">
          <thead className="bg-bg-panel text-xs text-text-muted">
            <tr>
              <th className="px-3 py-2 font-medium">完成时刻</th>
              <th className="px-3 py-2 font-medium">耗时</th>
              <th className="px-3 py-2 font-medium">操作</th>
              <th className="px-3 py-2 font-medium">表</th>
              <th className="px-3 py-2 font-medium">结果</th>
              <th className="px-3 py-2 font-medium">Trace ID</th>
            </tr>
          </thead>
          <tbody>
            {filtered.length === 0 ? (
              <tr>
                <td colSpan={6} className="px-3 py-8 text-center text-xs text-text-muted">
                  {loading ? '加载中…' : '暂无慢查询——阈值内一切正常，或查询量还不足'}
                </td>
              </tr>
            ) : (
              filtered.map((r, i) => (
                <tr key={i} className="border-t border-border hover:bg-bg-hover">
                  <td className="px-3 py-2 text-xs text-text-secondary">{fmtTime(r.finished_at_ms)}</td>
                  <td className="px-3 py-2 font-mono text-xs text-warning">{fmtLatency(r.latency_us)}</td>
                  <td className="px-3 py-2 text-xs">{r.query_type}</td>
                  <td className="px-3 py-2 text-xs">{r.table || '—'}</td>
                  <td className="px-3 py-2 text-xs">
                    {r.success ? (
                      <span className="text-success">成功</span>
                    ) : (
                      <span className="text-danger">失败</span>
                    )}
                  </td>
                  <td className="px-3 py-2 font-mono text-[11px] text-text-muted">{r.trace_id || '—'}</td>
                </tr>
              ))
            )}
          </tbody>
        </table>
      </div>
    </div>
  )
}
