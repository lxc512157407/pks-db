import { useEffect, useState } from 'react'
import { Activity, AlertCircle, Database, Gauge, Zap, TrendingUp } from 'lucide-react'
import { api, type MetricsInfo, type SystemInfo } from '../lib/api'
import { formatLatency, formatNumber, formatPercent } from '../lib/utils'

export default function Overview() {
  const [info, setInfo] = useState<SystemInfo | null>(null)
  const [metrics, setMetrics] = useState<MetricsInfo | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')

  async function refresh() {
    setLoading(true)
    setError('')
    try {
      const [infoResp, metricsResp] = await Promise.all([api.getInfo(), api.getMetrics()])
      setInfo(infoResp.data)
      setMetrics(metricsResp.data)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    refresh()
    const timer = setInterval(refresh, 5000)
    return () => clearInterval(timer)
  }, [])

  if (loading && !metrics) {
    return (
      <div className="flex h-full items-center justify-center text-text-secondary">
        加载中...
      </div>
    )
  }

  if (error) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{error}</p>
          <button
            onClick={refresh}
            className="mt-3 rounded bg-danger/20 px-4 py-1.5 text-xs text-danger hover:bg-danger/30"
          >
            重试
          </button>
        </div>
      </div>
    )
  }

  const cards = [
    {
      label: '总查询数',
      value: formatNumber(metrics?.query_count || 0),
      icon: Activity,
      color: 'text-info',
    },
    {
      label: '平均延迟',
      value: formatLatency(metrics?.avg_latency_us || 0),
      icon: Zap,
      color: 'text-success',
    },
    {
      label: 'P50 延迟',
      value: formatLatency(metrics?.p50_latency_us || 0),
      icon: Gauge,
      color: 'text-success',
    },
    {
      label: '缓存命中率',
      value: formatPercent(metrics?.cache_hit_rate || 0),
      icon: TrendingUp,
      color: 'text-accent',
    },
    {
      label: '表数量',
      value: String(info?.table_count || 0),
      icon: Database,
      color: 'text-warning',
    },
  ]

  return (
    <div className="animate-fade-in space-y-6">
      <div className="flex items-center justify-between">
        <h1 className="text-xl font-semibold text-text-primary">概览</h1>
        <button
          onClick={refresh}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* 卡片 */}
      <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-5 gap-4">
        {cards.map((card) => (
          <div
            key={card.label}
            className="rounded-xl border border-border bg-bg-card p-5 transition-colors hover:border-border-light"
          >
            <div className="flex items-center justify-between">
              <span className="text-xs text-text-muted">{card.label}</span>
              <card.icon className={`h-4 w-4 ${card.color}`} />
            </div>
            <p className="mt-3 text-2xl font-bold text-text-primary">{card.value}</p>
          </div>
        ))}
      </div>

      {/* 表列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        <h2 className="mb-3 text-sm font-medium text-text-primary">数据库表</h2>
        {info?.tables?.length ? (
          <div className="grid grid-cols-3 gap-2">
            {info.tables.map((table) => (
              <div
                key={table}
                className="flex items-center gap-2 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm"
              >
                <Database className="h-3.5 w-3.5 text-text-muted" />
                <span className="text-text-secondary">{table}</span>
              </div>
            ))}
          </div>
        ) : (
          <p className="py-8 text-center text-sm text-text-muted">暂无表，请通过 DSQP 或 SQL 创建</p>
        )}
      </div>

      {/* 详细指标 */}
      <div className="grid grid-cols-2 gap-4">
        <div className="rounded-xl border border-border bg-bg-card p-5">
          <h2 className="mb-3 text-sm font-medium text-text-primary">查询统计</h2>
          <div className="space-y-2 text-sm">
            <Row label="成功查询" value={String((metrics?.query_count || 0) - (metrics?.error_count || 0))} />
            <Row label="错误查询" value={String(metrics?.error_count || 0)} danger />
            <Row label="总延迟" value={formatLatency(metrics?.total_latency_us || 0)} />
            <Row label="P50 延迟" value={formatLatency(metrics?.p50_latency_us || 0)} />
            <Row label="P95 延迟" value={formatLatency(metrics?.p95_latency_us || 0)} />
            <Row label="P99 延迟" value={formatLatency(metrics?.p99_latency_us || 0)} />
          </div>
        </div>

        <div className="rounded-xl border border-border bg-bg-card p-5">
          <h2 className="mb-3 text-sm font-medium text-text-primary">缓存统计</h2>
          <div className="space-y-2 text-sm">
            <Row label="缓存条目" value={String(metrics?.cache_entries || 0)} />
            <Row label="总命中数" value={String(metrics?.cache_total_hits || 0)} />
            <Row label="命中率" value={formatPercent(metrics?.cache_hit_rate || 0)} />
          </div>
        </div>
      </div>
    </div>
  )
}

function Row({ label, value, danger }: { label: string; value: string; danger?: boolean }) {
  return (
    <div className="flex items-center justify-between border-b border-border/50 pb-2 last:border-0">
      <span className="text-text-muted">{label}</span>
      <span className={danger ? 'text-danger' : 'text-text-primary'}>{value}</span>
    </div>
  )
}
