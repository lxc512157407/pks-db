import { useState, useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ScrollText, RefreshCw, ShieldCheck, ShieldAlert, Loader2 } from 'lucide-react'
import { api } from '../lib/api'
import type { AuditVerifyResult } from '../lib/api'
import EChart, { CHART_COLORS, CHART_TEXT, darkTooltip } from '../components/EChart'

interface AuditEntry {
  timestamp: string
  agent_id: string
  operation: string
  table: string
  filters: any
  result: string
  rows_affected: number
  trace_id?: string | null
  ip?: string | null
}

export default function AuditLog() {
  const [tableFilter, setTableFilter] = useState('')
  const [limit] = useState(100)

  // ── 服务端状态走 useQuery（plan31 3.3）：审计日志离线可查（合规追溯兜底） ──
  // queryKey 含 tableFilter——过滤词变化自动重查（替代原 useEffect 依赖触发）。
  const logQuery = useQuery({
    queryKey: ['audit-log', limit, tableFilter],
    queryFn: () =>
      api.auditLog(limit, tableFilter || undefined).then((r) => ({
        entries: (r.data?.entries || []) as AuditEntry[],
        total: r.data?.total || 0,
      })),
  })
  const entries = logQuery.data?.entries || []
  const total = logQuery.data?.total || 0
  const loading = logQuery.isFetching
  const error = logQuery.error?.message || ''

  function loadLog() {
    logQuery.refetch()
  }

  // ── 审计状态 + 链校验（plan26 3.9）；状态卡失败不阻塞列表（retry:false 静默） ──
  const statusQuery = useQuery({
    queryKey: ['audit-status'],
    queryFn: () => api.getAuditStatus().then((r) => r.data),
    retry: false,
  })
  const status = statusQuery.data ?? null
  const [verifyResult, setVerifyResult] = useState<AuditVerifyResult | null>(null)
  const [verifying, setVerifying] = useState(false)

  async function verifyChain() {
    setVerifying(true)
    setVerifyResult(null)
    try {
      const r = await api.verifyAuditChain()
      setVerifyResult(r.data)
    } catch (e: any) {
      // 链校验请求失败也按"校验未通过"展示（不与列表 error 混流）
      setVerifyResult({ chain_intact: false, checked: 0, message: e.message })
    } finally {
      setVerifying(false)
    }
  }

  // ── 图表 options（ECharts 第二波）：entries 变化重算 ──
  const opDistOption = useMemo(() => {
    const byOp = new Map<string, number>()
    for (const e of entries) byOp.set(e.operation, (byOp.get(e.operation) || 0) + 1)
    return {
      tooltip: { ...darkTooltip, trigger: 'item' as const },
      legend: {
        type: 'scroll' as const,
        orient: 'vertical' as const,
        right: 0,
        top: 'middle',
        textStyle: { color: CHART_TEXT.secondary, fontSize: 10 },
        itemWidth: 12,
        itemHeight: 8,
      },
      series: [
        {
          type: 'pie' as const,
          radius: ['40%', '68%'],
          center: ['38%', '52%'],
          label: { show: false },
          itemStyle: { borderColor: '#12121f', borderWidth: 2 },
          data: [...byOp.entries()]
            .sort((a, b) => b[1] - a[1])
            .map(([name, value], i) => ({
              name,
              value,
              itemStyle: { color: CHART_COLORS[i % CHART_COLORS.length] },
            })),
        },
      ],
    }
  }, [entries])

  const timelineOption = useMemo(() => {
    const ops = [...new Set(entries.map((e) => e.operation))].sort()
    const opIdx = new Map(ops.map((op, i) => [op, i]))
    const okData = entries
      .filter((e) => e.result === 'success')
      .map((e) => [Date.parse(e.timestamp), opIdx.get(e.operation) ?? 0])
    const failData = entries
      .filter((e) => e.result !== 'success')
      .map((e) => [Date.parse(e.timestamp), opIdx.get(e.operation) ?? 0])
    return {
      grid: { left: 12, right: 12, top: 10, bottom: 24 },
      tooltip: {
        ...darkTooltip,
        trigger: 'item' as const,
        formatter: (p: any) => {
          const e = entries[p.dataIndex]
          if (!e) return ''
          return `${e.timestamp}<br/>${e.operation} · ${e.table || '—'} · ${e.result === 'success' ? '成功' : '失败'}`
        },
      },
      legend: { textStyle: { color: CHART_TEXT.secondary, fontSize: 10 }, top: 0, right: 0, itemWidth: 12, itemHeight: 8 },
      xAxis: {
        type: 'time' as const,
        axisLine: { lineStyle: { color: '#2a2a44' } },
        axisLabel: { color: CHART_TEXT.muted, fontSize: 10 },
      },
      yAxis: {
        type: 'category' as const,
        data: ops,
        axisLine: { lineStyle: { color: '#2a2a44' } },
        axisLabel: { color: CHART_TEXT.secondary, fontSize: 10 },
        splitLine: { lineStyle: { color: 'rgba(42,42,68,0.4)' } },
      },
      series: [
        {
          name: '成功',
          type: 'scatter' as const,
          symbolSize: 6,
          itemStyle: { color: CHART_COLORS[2], opacity: 0.8 },
          data: okData,
        },
        {
          name: '失败',
          type: 'scatter' as const,
          symbolSize: 8,
          itemStyle: { color: CHART_COLORS[4] },
          data: failData,
        },
      ],
    }
  }, [entries])

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <ScrollText className="h-5 w-5 text-accent" /> 审计日志
        </h1>
        <div className="flex items-center gap-2">
          <input
            value={tableFilter}
            onChange={(e) => setTableFilter(e.target.value)}
            placeholder="按表名过滤（可选）"
            className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs focus:border-accent focus:outline-none"
          />
          <button
            onClick={loadLog}
            disabled={loading}
            className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
          >
            {loading && <RefreshCw className="h-3.5 w-3.5 animate-spin" />}
            刷新
          </button>
        </div>
      </div>

      <p className="text-xs text-text-muted">
        最近 {entries.length} 条审计记录（共 {total} 条）。展示所有写操作（import / export / localize / query）的审计 trail。
      </p>

      {/* ── 审计状态与完整性（plan26 3.9） ── */}
      {status && (
        <div className="rounded-xl border border-border bg-bg-card p-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-4 text-[11px] text-text-muted">
              <span className="flex items-center gap-1">
                {verifyResult ? (
                  verifyResult.chain_intact ? (
                    <ShieldCheck className="h-3.5 w-3.5 text-success" />
                  ) : (
                    <ShieldAlert className="h-3.5 w-3.5 text-danger" />
                  )
                ) : (
                  <ShieldCheck className="h-3.5 w-3.5 text-accent" />
                )}
                SM3 哈希链
                {verifyResult &&
                  (verifyResult.chain_intact ? '完整' : '断裂')}
              </span>
              {status.retention.enabled ? (
                <>
                  <span>保留 {status.retention.retention_days} 天</span>
                  <span>归档目录 {status.retention.archive_dir}</span>
                  <span>GC 间隔 {status.retention.gc_interval_secs}s</span>
                  {status.retention.gc_check_interval_secs != null && (
                    <span
                      title="快速检查时钟：热表水位达到提前触发线（max_entries × 触发系数）时立即归档瘦身，不等大周期到点——高写入速率下削掉峰值内存"
                    >
                      水位检查 {status.retention.gc_check_interval_secs}s
                    </span>
                  )}
                  {status.retention.gc_trigger_ratio != null && (
                    <span
                      title={`提前触发系数：热表条数达 max_entries × ${status.retention.gc_trigger_ratio} 即 GC（1.0 = 关闭提前触发）`}
                    >
                      触发线 ×{status.retention.gc_trigger_ratio}
                    </span>
                  )}
                  {status.retention.gc_low_watermark_ratio != null && (
                    <span
                      title={`低水位系数：GC 后删到 max_entries × ${status.retention.gc_low_watermark_ratio} 为止——与触发线构成高低水位滞回，避免水位在触发线附近抖动导致 GC 空转`}
                    >
                      低水位 ×{status.retention.gc_low_watermark_ratio}
                    </span>
                  )}
                  {status.retention.channel_capacity != null && (
                    <span
                      title="审计写入 channel 容量（在途内存缓冲）：容量 × 单条大小（实测 ~80KB）≈ 峰值积压内存。写满后业务线程背压阻塞；低内存部署可调小，高突发可调大"
                    >
                      写入缓冲 {status.retention.channel_capacity} 条
                    </span>
                  )}
                </>
              ) : (
                <span>无限留存（retention_days=0，GC 未启动）</span>
              )}
            </div>
            <button
              onClick={verifyChain}
              disabled={verifying}
              className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
            >
              {verifying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ShieldCheck className="h-3.5 w-3.5" />}
              {verifying ? '校验中…' : '校验哈希链'}
            </button>
          </div>
          {verifyResult && (
            <p className={`mt-2 text-[11px] ${verifyResult.chain_intact ? 'text-success' : 'text-danger'}`}>
              {verifyResult.chain_intact
                ? `已校验 ${verifyResult.checked} 条记录：链完整，未检测到篡改。`
                : `链断裂（已检 ${verifyResult.checked} 条）：${verifyResult.first_break}`}
            </p>
          )}
          <p className="mt-1.5 text-[10px] text-text-muted">
            保留期 / 归档目录 / GC 间隔为构建期参数（C 类·重启生效，配置走 pks.toml [audit] 段）；
            超 retention_days 的记录由后台线程先归档 WORM 文件再从热表删除，链首锚点随之推进（链不断裂）。
          </p>
        </div>
      )}

      {error && (
        <div className="rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          {error}
        </div>
      )}

      {/* ── 图表（ECharts 第二波）：操作分布 + 事件时间线，随表名过滤联动 ── */}
      {entries.length > 0 && (
        <div className="grid grid-cols-1 xl:grid-cols-2 gap-4">
          <div className="rounded-xl border border-border bg-bg-card p-3">
            <h2 className="mb-1 text-xs font-medium text-text-secondary">操作类型分布（近期 {entries.length} 条）</h2>
            <EChart option={opDistOption} height={220} />
          </div>
          <div className="rounded-xl border border-border bg-bg-card p-3">
            <h2 className="mb-1 text-xs font-medium text-text-secondary">事件时间线（Y 轴=操作类型，颜色=成败）</h2>
            <EChart option={timelineOption} height={220} />
          </div>
        </div>
      )}

      <div className="rounded-xl border border-border bg-bg-card">
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-border text-text-secondary">
                <th className="px-4 py-3 font-medium">时间</th>
                <th className="px-4 py-3 font-medium">操作</th>
                <th className="px-4 py-3 font-medium">表</th>
                <th className="px-4 py-3 font-medium">操作者</th>
                <th className="px-4 py-3 font-medium">结果</th>
                <th className="px-4 py-3 font-medium">影响行数</th>
                <th className="px-4 py-3 font-medium">来源 IP</th>
                <th className="px-4 py-3 font-medium">详情</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {entries.length === 0 && !loading && (
                <tr>
                  <td colSpan={8} className="px-4 py-8 text-center text-text-muted">
                    暂无审计记录
                  </td>
                </tr>
              )}
              {entries.map((entry, idx) => (
                <tr key={`${entry.timestamp}-${idx}`} className="hover:bg-bg-hover/50">
                  <td className="px-4 py-2.5 font-mono text-text-secondary">
                    {entry.timestamp}
                  </td>
                  <td className="px-4 py-2.5">
                    <span className="rounded-full bg-bg-panel px-2 py-0.5 text-text-primary">
                      {entry.operation}
                    </span>
                  </td>
                  <td className="px-4 py-2.5 font-mono">{entry.table}</td>
                  <td className="px-4 py-2.5 text-text-secondary">{entry.agent_id}</td>
                  <td className="px-4 py-2.5">
                    {entry.result === 'success' ? (
                      <span className="text-emerald-600">成功</span>
                    ) : (
                      <span className="text-rose-600">失败</span>
                    )}
                  </td>
                  <td className="px-4 py-2.5 font-mono">{entry.rows_affected.toLocaleString()}</td>
                  <td className="px-4 py-2.5 font-mono text-text-secondary">
                    {entry.ip || '-'}
                  </td>
                  <td className="px-4 py-2.5">
                    <details className="group">
                      <summary className="cursor-pointer text-accent hover:underline">
                        查看参数
                      </summary>
                      <pre className="mt-1 rounded-lg bg-bg-panel p-2 text-[10px] text-text-secondary">
                        {JSON.stringify(entry.filters, null, 2)}
                      </pre>
                    </details>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  )
}
