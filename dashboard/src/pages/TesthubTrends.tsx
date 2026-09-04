import { useMemo, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { AlertCircle } from 'lucide-react'
import { dsqpSelectAll } from '../lib/dsqp'
import EChart, { CHART_COLORS, CHART_TEXT, darkTooltip } from '../components/EChart'

/**
 * 测试中心 · TPC-H 性能趋势（plan42 §八 P4 第 2 页）
 *
 * - 时间线：task_metrics(task_name=tpch, metric_name=median_ms) 按 case_name 分查询
 * - 基线带：baselines(task_name=tpch) 当前值 ±20%（**仅展示**——±20% 判定只有
 *   perf 门一重，平台内不设第二道门，防双重阈值叠加误报）
 * - 超标点：超出 +20% 的点标红（展示性提示，非门禁结论）
 */

interface MetricRow {
  run_id: string
  case_name: string
  metric_name: string
  metric_value: number
  recorded_ts: number
}

interface BaselineRow {
  task_name: string
  metric_name: string // 形如 Q1_median_ms
  median_value: number
  sample_count: number
}

function qnum(caseName: string): number {
  const m = /^Q(\d+)$/.exec(caseName || '')
  return m ? Number(m[1]) : 999
}

export default function TesthubTrends() {
  const [sel, setSel] = useState<string>('Q1')

  const metricsQuery = useQuery({
    queryKey: ['th-tpch-metrics'],
    queryFn: () => dsqpSelectAll<MetricRow>('task_metrics', { task_name: 'tpch' }),
    retry: 1,
  })
  const baseQuery = useQuery({
    queryKey: ['th-tpch-baselines'],
    queryFn: () => dsqpSelectAll<BaselineRow>('baselines', { task_name: 'tpch' }),
    retry: false,
  })

  // 只取 median_ms 指标（task_metrics 还有 rows 等其它指标）
  const medianRows = useMemo(
    () => (metricsQuery.data ?? []).filter((r) => r.metric_name === 'median_ms'),
    [metricsQuery.data],
  )

  const cases = useMemo(() => {
    const s = new Set(medianRows.map((r) => r.case_name))
    return [...s].sort((a, b) => qnum(a) - qnum(b))
  }, [medianRows])

  // 基线映射：Q1_median_ms -> {baseline, samples}
  const baseMap = useMemo(() => {
    const m = new Map<string, { baseline: number; samples: number }>()
    for (const b of baseQuery.data ?? []) {
      const q = b.metric_name.replace(/_median_ms$/, '')
      if (q !== b.metric_name) m.set(q, { baseline: b.median_value, samples: b.sample_count })
    }
    return m
  }, [baseQuery.data])

  // 每查询全部点位（时间升序）+ 最新值/基线摘要
  const seriesByCase = useMemo(() => {
    const m = new Map<string, MetricRow[]>()
    for (const r of medianRows) {
      const arr = m.get(r.case_name) ?? []
      arr.push(r)
      m.set(r.case_name, arr)
    }
    for (const arr of m.values()) arr.sort((a, b) => (a.recorded_ts || 0) - (b.recorded_ts || 0))
    return m
  }, [medianRows])

  const summary = useMemo(
    () =>
      cases.map((c) => {
        const arr = seriesByCase.get(c) ?? []
        const latest = arr.length ? arr[arr.length - 1] : null
        const b = baseMap.get(c) ?? null
        const deltaPct =
          latest && b && b.baseline > 0
            ? ((latest.metric_value - b.baseline) / b.baseline) * 100
            : null
        return {
          q: c,
          latest: latest?.metric_value ?? null,
          baseline: b?.baseline ?? null,
          samples: b?.samples ?? 0,
          deltaPct,
          over: deltaPct != null && deltaPct > 20,
        }
      }),
    [cases, seriesByCase, baseMap],
  )

  const selRows = seriesByCase.get(sel) ?? []
  const selBase = baseMap.get(sel)?.baseline ?? null

  const option = useMemo(() => {
    const axisCommon = {
      axisLine: { lineStyle: { color: '#2a2a44' } },
      axisLabel: { color: CHART_TEXT.muted, fontSize: 10 },
      splitLine: { lineStyle: { color: 'rgba(42,42,68,0.5)' } },
    }
    const lineData = selRows.map((r) => [r.recorded_ts, r.metric_value])
    // 基线 ±20% 阴影带（仅展示）：stack 两层拼带——底层 0.8b 隐形，顶层 0.4b 填充
    const bandLow = selBase != null ? selBase * 0.8 : null
    const bandSpan = selBase != null ? selBase * 0.4 : null
    const series: any[] = [
      {
        name: 'median_ms',
        type: 'line',
        showSymbol: lineData.length <= 30,
        itemStyle: { color: CHART_COLORS[0] },
        lineStyle: { width: 1.5 },
        data: lineData,
        z: 10,
      },
    ]
    if (bandLow != null && bandSpan != null) {
      const x0 = lineData.length ? lineData[0][0] : Date.now() - 86400000 * 7
      const x1 = lineData.length ? lineData[lineData.length - 1][0] : Date.now()
      series.push(
        {
          name: 'band-low',
          type: 'line',
          stack: 'band',
          data: [
            [x0, bandLow],
            [x1, bandLow],
          ],
          lineStyle: { opacity: 0 },
          symbol: 'none',
          silent: true,
          tooltip: { show: false },
        },
        {
          name: 'band',
          type: 'line',
          stack: 'band',
          data: [
            [x0, bandSpan],
            [x1, bandSpan],
          ],
          lineStyle: { opacity: 0 },
          symbol: 'none',
          areaStyle: { color: 'rgba(61,220,151,0.10)' },
          silent: true,
          tooltip: { show: false },
        },
      )
      if (selBase != null) {
        series.push({
          name: 'baseline',
          type: 'line',
          data: [
            [x0, selBase],
            [x1, selBase],
          ],
          lineStyle: { color: CHART_COLORS[2], type: 'dashed', width: 1 },
          symbol: 'none',
          silent: true,
        })
      }
      // 超标红点（> +20%，展示性提示）
      const over = selRows
        .filter((r) => selBase != null && r.metric_value > selBase * 1.2)
        .map((r) => [r.recorded_ts, r.metric_value])
      if (over.length) {
        series.push({
          name: '>+20%',
          type: 'scatter',
          symbolSize: 9,
          itemStyle: { color: CHART_COLORS[4] },
          data: over,
          z: 20,
        })
      }
    }
    return {
      grid: { left: 56, right: 16, top: 30, bottom: 28 },
      tooltip: {
        ...darkTooltip,
        trigger: 'axis',
        valueFormatter: (v: number) => (v == null ? '—' : `${v.toFixed(1)} ms`),
      },
      xAxis: { type: 'time', ...axisCommon, splitLine: { show: false } },
      yAxis: {
        type: 'value',
        name: 'ms',
        nameTextStyle: { color: CHART_TEXT.muted },
        ...axisCommon,
        scale: true,
      },
      series,
    }
  }, [selRows, selBase])

  const loading = metricsQuery.isLoading
  const error = (metricsQuery.error as Error)?.message || ''

  if (loading) {
    return <div className="flex h-full items-center justify-center text-text-secondary">加载中...</div>
  }
  if (error) {
    return (
      <div className="flex h-full items-center justify-center">
        <div className="rounded-lg border border-danger/30 bg-danger/10 px-6 py-4 text-center">
          <AlertCircle className="mx-auto mb-2 h-8 w-8 text-danger" />
          <p className="text-sm text-danger">{error}</p>
          <button
            onClick={() => metricsQuery.refetch()}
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
          <h1 className="text-xl font-semibold text-text-primary">测试中心 · TPC-H 性能趋势</h1>
          <p className="mt-1 text-xs text-text-muted">
            基线 ±20% 阴影带仅展示（门禁判定只在 perf 门）；红点 = 超基线 +20% 的展示性提示
          </p>
        </div>
        <button
          onClick={() => {
            metricsQuery.refetch()
            baseQuery.refetch()
          }}
          className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary transition-colors hover:bg-bg-hover"
        >
          刷新
        </button>
      </div>

      {/* 查询选择器 */}
      <div className="flex flex-wrap gap-1.5">
        {summary.map((s) => (
          <button
            key={s.q}
            onClick={() => setSel(s.q)}
            className={`rounded border px-2 py-1 text-xs transition-colors ${
              sel === s.q
                ? 'border-accent bg-accent-dim text-accent'
                : 'border-border bg-bg-card text-text-secondary hover:bg-bg-hover'
            }`}
            title={s.baseline != null ? `基线 ${s.baseline.toFixed(1)}ms` : '无基线'}
          >
            {s.q}
            {s.latest != null && (
              <span className={`ml-1.5 ${s.over ? 'text-danger' : 'text-success'}`}>●</span>
            )}
          </button>
        ))}
        {summary.length === 0 && <span className="text-xs text-text-muted">暂无 tpch metrics 数据</span>}
      </div>

      {/* 主图：选中查询时间线 + 基线带 */}
      <div className="rounded-xl border border-border bg-bg-card p-4">
        <div className="mb-1 flex items-center justify-between">
          <h2 className="text-sm font-medium text-text-primary">{sel} · median_ms 时间线</h2>
          <span className="text-[11px] text-text-muted">
            {selBase != null
              ? `基线 ${selBase.toFixed(1)}ms · 带 [${(selBase * 0.8).toFixed(0)}, ${(selBase * 1.2).toFixed(0)}]ms`
              : '无基线（样本不足或未回写）'}
            {' · '}
            {selRows.length} 个数据点
          </span>
        </div>
        {selRows.length === 0 ? (
          <div className="flex items-center justify-center text-xs text-text-muted" style={{ height: 260 }}>
            该查询暂无数据
          </div>
        ) : (
          <EChart option={option} height={280} />
        )}
      </div>

      {/* 22 查询总览表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        <h2 className="mb-3 text-sm font-medium text-text-primary">22 查询最新值 vs 基线</h2>
        {summary.length === 0 ? (
          <p className="py-6 text-center text-sm text-text-muted">暂无数据</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="pb-2 pr-4 font-medium">查询</th>
                  <th className="pb-2 pr-4 font-medium">最新 median_ms</th>
                  <th className="pb-2 pr-4 font-medium">基线 ms</th>
                  <th className="pb-2 pr-4 font-medium">基线样本</th>
                  <th className="pb-2 pr-4 font-medium">Δ%</th>
                  <th className="pb-2 font-medium">状态</th>
                </tr>
              </thead>
              <tbody>
                {summary.map((s) => (
                  <tr
                    key={s.q}
                    className={`cursor-pointer border-b border-border/40 hover:bg-bg-hover ${
                      sel === s.q ? 'bg-bg-panel' : ''
                    }`}
                    onClick={() => setSel(s.q)}
                  >
                    <td className="py-1.5 pr-4 font-mono text-text-primary">{s.q}</td>
                    <td className="py-1.5 pr-4 text-text-secondary">
                      {s.latest != null ? s.latest.toFixed(1) : '—'}
                    </td>
                    <td className="py-1.5 pr-4 text-text-secondary">
                      {s.baseline != null ? s.baseline.toFixed(1) : '—'}
                    </td>
                    <td className="py-1.5 pr-4 text-text-muted">{s.baseline != null ? s.samples : '—'}</td>
                    <td
                      className={`py-1.5 pr-4 font-mono ${
                        s.deltaPct == null ? 'text-text-muted' : s.over ? 'text-danger' : 'text-success'
                      }`}
                    >
                      {s.deltaPct != null ? `${s.deltaPct > 0 ? '+' : ''}${s.deltaPct.toFixed(1)}%` : '—'}
                    </td>
                    <td className="py-1.5">
                      {s.deltaPct == null ? (
                        <span className="text-text-muted">—</span>
                      ) : s.over ? (
                        <span className="text-danger">● 超 +20%</span>
                      ) : (
                        <span className="text-success">● 带内</span>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}
