/**
 * ECharts 轻量封装（plan31 4.2 P1：图表第一波）
 *
 * - 按需引入（LineChart/PieChart/ScatterChart/HeatmapChart + 组件），控制体积
 * - 深空主题：色板/文字/背景与 tailwind.config.js 对齐
 * - setOption(option, { notMerge: true })：父组件每次给全量 option，
 *   避免数据点收缩时旧序列残留（merge 模式的经典坑）
 * - ResizeObserver 自适应容器宽度（侧栏折叠/窗口缩放）
 */
import { useEffect, useRef } from 'react'
import * as echarts from 'echarts/core'
import { LineChart, PieChart, ScatterChart, HeatmapChart, BarChart } from 'echarts/charts'
import {
  GridComponent,
  TooltipComponent,
  LegendComponent,
  DataZoomComponent,
  VisualMapComponent,
  TitleComponent,
} from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'

echarts.use([
  LineChart,
  PieChart,
  ScatterChart,
  HeatmapChart,
  BarChart,
  GridComponent,
  TooltipComponent,
  LegendComponent,
  DataZoomComponent,
  VisualMapComponent,
  TitleComponent,
  CanvasRenderer,
])

// 深空主题（与 tailwind.config.js 色板一致）
export const CHART_COLORS = [
  '#7c5cff', // accent
  '#4dabf7', // info
  '#3ddc97', // success
  '#ffb84d', // warning
  '#ff5c7c', // danger
  '#8f72ff',
  '#9494b8',
]
export const CHART_TEXT = {
  primary: '#e8e8f0',
  secondary: '#9494b8',
  muted: '#6a6a8a',
}
export const CHART_BORDER = '#2a2a44'

/** 公共暗色基底：tooltip/legend/坐标轴样式（各页 option 里浅合并即可） */
export const darkTooltip = {
  backgroundColor: '#1a1a2e',
  borderColor: '#2a2a44',
  textStyle: { color: '#e8e8f0', fontSize: 11 },
}

export interface EChartProps {
  option: echarts.EChartsCoreOption
  height?: number
  className?: string
}

export default function EChart({ option, height = 260, className }: EChartProps) {
  const containerRef = useRef<HTMLDivElement>(null)
  const chartRef = useRef<echarts.ECharts | null>(null)

  useEffect(() => {
    if (!containerRef.current) return
    const chart = echarts.init(containerRef.current)
    chartRef.current = chart
    const ro = new ResizeObserver(() => chart.resize())
    ro.observe(containerRef.current)
    return () => {
      ro.disconnect()
      chart.dispose()
      chartRef.current = null
    }
  }, [])

  useEffect(() => {
    chartRef.current?.setOption(option, { notMerge: true })
  }, [option])

  return <div ref={containerRef} className={className} style={{ height }} />
}
