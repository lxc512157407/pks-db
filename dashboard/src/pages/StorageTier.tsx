import { useState, useEffect, useMemo, useRef } from 'react'
import { useQuery } from '@tanstack/react-query'
import {
  HardDrive,
  Save,
  RefreshCw,
  Loader2,
  CheckCircle2,
  XCircle,
  AlertTriangle,
  Cloud,
  Server,
  FolderOpen,
  Globe,
  TestTube2,
} from 'lucide-react'
import { api } from '../lib/api'
import EChart, { CHART_COLORS, CHART_TEXT, darkTooltip } from '../components/EChart'

/** 分层趋势采样点（30s 轮询到点时采一次；页面停留积累，离开即弃——
 *  分层迁移是慢过程，趋势窗口 30 分钟足够看降级/晋升活动） */
interface TierPoint {
  at: number
  hot: number
  warm: number
  cold: number
  demotions: number
  promotions: number
}

const MAX_TIER_POINTS = 60 // 30s × 60 = 30 分钟

/* ─── 常量 ─── */
const COLD_TIERS = [
  { value: 'local_file', label: '本地文件', desc: '本地 NVMe/SSD 文件系统（默认）', icon: FolderOpen },
  { value: 'object_store', label: '对象存储', desc: 'S3 / OSS / MinIO / Azure / GCS', icon: Cloud },
  { value: 'shared_wal', label: '共享 WAL', desc: '分布式共享日志集群内冷存', icon: Globe },
  { value: 'rpc', label: 'RPC 存算分离', desc: '计算节点转发到专用存储节点', icon: Server },
] as const

const OS_BACKENDS = [
  { value: 's3', label: 'S3 / 兼容（MinIO / OSS / CEPH）' },
  { value: 'azure', label: 'Azure Blob Storage' },
  { value: 'gcs', label: 'Google Cloud Storage' },
  { value: 'local', label: '本地目录（mock）' },
  { value: 'memory', label: '内存（测试）' },
] as const

type ColdTier = (typeof COLD_TIERS)[number]['value']

interface ObjectStoreConfig {
  backend: string
  endpoint: string
  bucket: string
  prefix: string
  region: string
  access_key_id: string
  secret_access_key: string
  allow_http: boolean
}

interface RpcConfig {
  target_node: number
}

interface StorageSection {
  cold_tier: ColdTier | null
  object_store: ObjectStoreConfig | null
  rpc: RpcConfig | null
}

interface TieredStatsTable {
  table: string
  hot_blocks: number
  warm_blocks: number
  cold_blocks: number
  hot_memory: number
  warm_memory: number
  demotions: number
  promotions: number
  evictions: number
  memory_saved: number
}

interface StorageStatsResponse {
  cold_tier: string
  cold_gc_enabled: boolean
  table_count: number
  totals: TieredStatsTable
  per_table: TieredStatsTable[]
}

/* ─── 辅助 ─── */
function fmtBytes(b: number): string {
  if (b === 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  const i = Math.floor(Math.log(b) / Math.log(1024))
  return `${(b / 1024 ** i).toFixed(i === 0 ? 0 : 2)} ${units[i]}`
}

/* ─── 组件 ─── */
export default function StorageTier() {
  // ── 状态 ──
  const [config, setConfig] = useState<StorageSection>({
    cold_tier: 'local_file',
    object_store: null,
    rpc: null,
  })
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [persist, setPersist] = useState(true)
  const [error, setError] = useState('')
  const [result, setResult] = useState<any>(null)

  // 连接测试
  const [testing, setTesting] = useState(false)
  const [testResult, setTestResult] = useState<{ ok: boolean; message: string } | null>(null)

  // 原始 config（用于回退）
  const [rawConfig, setRawConfig] = useState<any>(null)

  // ── 加载配置 + 统计（plan31 3.3：服务端状态走 useQuery；统计 30s 自动刷新） ──
  const cfgQuery = useQuery({
    queryKey: ['config'],
    queryFn: () => api.getConfig().then((r) => r.data.config),
  })
  const statsQuery = useQuery({
    queryKey: ['storage-stats'],
    queryFn: () =>
      api.getStorageStats().then((r) => {
        if (r.data.success) return r.data.data as StorageStatsResponse
        throw new Error(r.data.error || '获取统计失败')
      }),
    refetchInterval: 30_000,
  })

  // 配置回填本地可编辑态（服务端值 → 表单）：查询返回/刷新时同步
  useEffect(() => {
    const cfg = cfgQuery.data
    if (!cfg) return
    setRawConfig(cfg)

    const storage = cfg.storage || {}
    const coldTier = (storage.cold_tier as ColdTier) || 'local_file'

    // object_store 配置：如果 cold_tier 不是 object_store，仍然加载以便编辑
    const objectStore: ObjectStoreConfig | null = storage.object_store
      ? {
          backend: String(storage.object_store.backend ?? 'memory'),
          endpoint: String(storage.object_store.endpoint ?? ''),
          bucket: String(storage.object_store.bucket ?? 'pks-db'),
          prefix: String(storage.object_store.prefix ?? 'cold'),
          region: String(storage.object_store.region ?? ''),
          access_key_id: String(storage.object_store.access_key_id ?? ''),
          secret_access_key: String(storage.object_store.secret_access_key ?? ''),
          allow_http: Boolean(storage.object_store.allow_http),
        }
      : null

    setConfig({
      cold_tier: coldTier,
      object_store: objectStore,
      rpc: storage.rpc ? { target_node: Number(storage.rpc.target_node ?? 0) } : null,
    })
    setError('')
  }, [cfgQuery.data])

  useEffect(() => {
    if (cfgQuery.error) setError((cfgQuery.error as any).message)
  }, [cfgQuery.error])

  // ── 分层趋势采样（ECharts 第三波）：30s 轮询到点采一次，页面停留积累 ──
  const [tierSeries, setTierSeries] = useState<TierPoint[]>([])
  const lastTierRef = useRef<{ dem: number; pro: number; at: number } | null>(null)
  useEffect(() => {
    const t = statsQuery.data?.totals
    if (!t) return
    const now = Date.now()
    const prev = lastTierRef.current
    // counter 回退（服务重启）→ 丢弃迁移增量点，等下一拍重建基线
    if (prev && t.demotions >= prev.dem && t.promotions >= prev.pro && now > prev.at) {
      setTierSeries((s) => [
        ...s.slice(-(MAX_TIER_POINTS - 1)),
        {
          at: now,
          hot: t.hot_blocks,
          warm: t.warm_blocks,
          cold: t.cold_blocks,
          demotions: t.demotions - prev.dem,
          promotions: t.promotions - prev.pro,
        },
      ])
    } else {
      setTierSeries((s) => [
        ...s.slice(-(MAX_TIER_POINTS - 1)),
        { at: now, hot: t.hot_blocks, warm: t.warm_blocks, cold: t.cold_blocks, demotions: 0, promotions: 0 },
      ])
    }
    lastTierRef.current = { dem: t.demotions, pro: t.promotions, at: now }
  }, [statsQuery.data])

  const stats = statsQuery.data ?? null
  const loading = cfgQuery.isPending
  const statsLoading = statsQuery.isFetching
  const statsError = statsQuery.error?.message || ''

  function load() {
    cfgQuery.refetch()
  }
  function loadStats() {
    statsQuery.refetch()
  }

  // ── 图表 options（ECharts 第三波） ──
  const tierAxisCommon = {
    axisLine: { lineStyle: { color: '#2a2a44' } },
    axisLabel: { color: CHART_TEXT.muted, fontSize: 10 },
    splitLine: { lineStyle: { color: 'rgba(42,42,68,0.5)' } },
  }
  const tierTrendOption = useMemo(
    () => ({
      grid: { left: 44, right: 44, top: 28, bottom: 24 },
      tooltip: { ...darkTooltip, trigger: 'axis' as const },
      legend: { textStyle: { color: CHART_TEXT.secondary, fontSize: 10 }, top: 0, itemWidth: 14, itemHeight: 8 },
      xAxis: { type: 'time' as const, ...tierAxisCommon, splitLine: { show: false } },
      yAxis: [
        { type: 'value' as const, name: '块数', nameTextStyle: { color: CHART_TEXT.muted }, ...tierAxisCommon },
        { type: 'value' as const, name: '迁移/拍', nameTextStyle: { color: CHART_TEXT.muted }, ...tierAxisCommon, splitLine: { show: false } },
      ],
      series: [
        { name: 'Hot', type: 'line' as const, showSymbol: false, itemStyle: { color: CHART_COLORS[2] }, lineStyle: { width: 1.5 }, data: tierSeries.map((p) => [p.at, p.hot]) },
        { name: 'Warm', type: 'line' as const, showSymbol: false, itemStyle: { color: CHART_COLORS[1] }, lineStyle: { width: 1.5 }, data: tierSeries.map((p) => [p.at, p.warm]) },
        { name: 'Cold', type: 'line' as const, showSymbol: false, itemStyle: { color: CHART_COLORS[3] }, lineStyle: { width: 1.5 }, data: tierSeries.map((p) => [p.at, p.cold]) },
        { name: '降级', type: 'bar' as const, yAxisIndex: 1, barMaxWidth: 6, itemStyle: { color: 'rgba(255,184,77,0.55)' }, data: tierSeries.map((p) => [p.at, p.demotions]) },
        { name: '晋升', type: 'bar' as const, yAxisIndex: 1, barMaxWidth: 6, itemStyle: { color: 'rgba(61,220,151,0.55)' }, data: tierSeries.map((p) => [p.at, p.promotions]) },
      ],
    }),
    [tierSeries],
  )
  const perTableOption = useMemo(() => {
    const rows = (stats?.per_table ?? []).slice().sort((a, b) => b.hot_blocks + b.warm_blocks + b.cold_blocks - (a.hot_blocks + a.warm_blocks + a.cold_blocks)).slice(0, 15)
    return {
      grid: { left: 8, right: 16, top: 28, bottom: 24, containLabel: true },
      tooltip: {
        ...darkTooltip,
        trigger: 'axis' as const,
        valueFormatter: (v: number) => `${v} 块`,
      },
      legend: { textStyle: { color: CHART_TEXT.secondary, fontSize: 10 }, top: 0, itemWidth: 14, itemHeight: 8 },
      xAxis: {
        type: 'category' as const,
        data: rows.map((r) => r.table),
        ...tierAxisCommon,
        splitLine: { show: false },
        axisLabel: { ...tierAxisCommon.axisLabel, interval: 0, rotate: rows.length > 6 ? 30 : 0 },
      },
      yAxis: { type: 'value' as const, name: '块数', nameTextStyle: { color: CHART_TEXT.muted }, ...tierAxisCommon },
      series: [
        { name: 'Hot', type: 'bar' as const, stack: 'tier' as const, barMaxWidth: 22, itemStyle: { color: CHART_COLORS[2] }, data: rows.map((r) => r.hot_blocks) },
        { name: 'Warm', type: 'bar' as const, stack: 'tier' as const, itemStyle: { color: CHART_COLORS[1] }, data: rows.map((r) => r.warm_blocks) },
        { name: 'Cold', type: 'bar' as const, stack: 'tier' as const, itemStyle: { color: CHART_COLORS[3] }, data: rows.map((r) => r.cold_blocks) },
      ],
    }
  }, [stats])

  // ── 保存 ──
  async function save() {
    setSaving(true)
    setSaved(false)
    setResult(null)
    try {
      // 构造要发送的 config 片段
      const newConfig = {
        ...rawConfig,
        storage: {
          ...rawConfig.storage,
          cold_tier: config.cold_tier,
          object_store: config.object_store,
          rpc: config.rpc,
        },
      }

      const resp = await api.putConfig(newConfig, persist)
      setResult(resp.data)
      setSaved(true)
      setTimeout(() => setSaved(false), 4000)
      setRawConfig(newConfig)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setSaving(false)
    }
  }

  // ── 重载 ──
  async function reload() {
    try {
      const resp = await api.reloadConfig()
      setResult(resp.data)
      load()
      loadStats()
    } catch (e: any) {
      setError(e.message)
    }
  }

  // ── 连接测试 ──
  async function testConnection() {
    if (!config.object_store) return
    setTesting(true)
    setTestResult(null)
    try {
      const resp = await api.testStorageConnection({
        backend: config.object_store.backend,
        endpoint: config.object_store.endpoint,
        bucket: config.object_store.bucket,
        prefix: config.object_store.prefix,
        region: config.object_store.region,
        access_key_id: config.object_store.access_key_id,
        secret_access_key: config.object_store.secret_access_key,
        allow_http: config.object_store.allow_http,
      })
      if (resp.data.success) {
        setTestResult({ ok: resp.data.data.ok, message: resp.data.data.message || resp.data.data.error })
      } else {
        setTestResult({ ok: false, message: resp.data.error })
      }
    } catch (e: any) {
      setTestResult({ ok: false, message: e.message })
    } finally {
      setTesting(false)
    }
  }

  // ── 子字段更新 ──
  function updateOs(field: keyof ObjectStoreConfig, value: any) {
    setConfig((prev) => ({
      ...prev,
      object_store: prev.object_store ? { ...prev.object_store, [field]: value } : null,
    }))
  }

  function updateRpc(field: keyof RpcConfig, value: any) {
    setConfig((prev) => ({
      ...prev,
      rpc: prev.rpc ? { ...prev.rpc, [field]: value } : null,
    }))
  }

  // ── 渲染 ──
  if (loading) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
      </div>
    )
  }

  if (error && !rawConfig) {
    return <div className="flex h-full items-center justify-center text-danger">{error}</div>
  }

  const selectedTier = config.cold_tier
  const showObjectStore = selectedTier === 'object_store'
  const showRpc = selectedTier === 'rpc'

  return (
    <div className="animate-fade-in space-y-5">
      {/* ── 头部 ── */}
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <HardDrive className="h-5 w-5 text-accent" />
          存储分层
        </h1>
        <div className="flex items-center gap-2">
          <label className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary cursor-pointer hover:bg-bg-hover">
            <input type="checkbox" checked={persist} onChange={(e) => setPersist(e.target.checked)} className="accent-accent" />
            落盘
          </label>
          <button onClick={reload} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" />
            重载
          </button>
          <button
            onClick={save}
            disabled={saving}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            {saving ? <Loader2 className="h-3 w-3 animate-spin" /> : saved ? <CheckCircle2 className="h-3 w-3" /> : <Save className="h-3 w-3" />}
            {saved ? '已保存' : '保存配置'}
          </button>
        </div>
      </div>

      {/* ── 结果 / 错误横幅 ── */}
      {result && (
        <div className={`rounded-lg border px-3 py-2 text-xs ${result.success ? 'border-success/30 bg-success/5 text-success' : 'border-danger/30 bg-danger/5 text-danger'}`}>
          {result.success ? '配置已应用' : `应用失败: ${result.error}`}
          {result.persisted ? ' · 已落盘' : result.persist_error ? ` · 落盘失败: ${result.persist_error}` : ''}
        </div>
      )}
      {error && <p className="text-sm text-danger">{error}</p>}

      {/* ═══════════════════════════════════════════
          区域 1 — 冷层后端选择
      ═══════════════════════════════════════════ */}
      <section className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-5 py-3">
          <h2 className="text-sm font-medium text-text-primary">冷层后端</h2>
          <p className="text-[11px] text-text-muted">选择冷分层存储后端。切换后需重启生效，并可能触发冷块迁移。</p>
        </div>
        <div className="p-4">
          <div className="grid grid-cols-2 gap-3">
            {COLD_TIERS.map((tier) => {
              const Icon = tier.icon
              const active = selectedTier === tier.value
              return (
                <button
                  key={tier.value}
                  onClick={() => setConfig((prev) => ({ ...prev, cold_tier: tier.value }))}
                  className={`flex items-start gap-3 rounded-lg border p-3 text-left transition-colors ${
                    active ? 'border-accent bg-accent-dim/50' : 'border-border bg-bg-panel hover:bg-bg-hover'
                  }`}
                >
                  <Icon className={`mt-0.5 h-5 w-5 shrink-0 ${active ? 'text-accent' : 'text-text-muted'}`} />
                  <div>
                    <div className={`text-sm font-medium ${active ? 'text-accent' : 'text-text-primary'}`}>{tier.label}</div>
                    <div className="text-[11px] text-text-muted">{tier.desc}</div>
                  </div>
                </button>
              )
            })}
          </div>
          {selectedTier !== 'local_file' && (
            <div className="mt-3 flex items-center gap-2 rounded-lg border border-warning/30 bg-warning/5 px-3 py-2 text-xs text-warning">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              切换冷层后端涉及冷块迁移，建议在维护窗口操作。切换后需重启数据库。
            </div>
          )}
        </div>
      </section>

      {/* ═══════════════════════════════════════════
          区域 2 — 对象存储配置（仅 cold_tier=object_store 时显示）
      ═══════════════════════════════════════════ */}
      {showObjectStore && (
        <section className="rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-5 py-3">
            <h2 className="text-sm font-medium text-text-primary">对象存储配置</h2>
            <p className="text-[11px] text-text-muted">配置 S3 / MinIO / OSS / Azure / GCS 连接参数。凭据仅用于连接测试，不落盘。</p>
          </div>
          <div className="space-y-4 p-5">
            {/* 后端类型 */}
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-text-secondary">后端类型</label>
              <select
                value={config.object_store?.backend ?? 'memory'}
                onChange={(e) => updateOs('backend', e.target.value)}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
              >
                {OS_BACKENDS.map((b) => (
                  <option key={b.value} value={b.value}>
                    {b.label}
                  </option>
                ))}
              </select>
            </div>

            {/* Endpoint + Bucket */}
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Endpoint</label>
                <input
                  type="text"
                  placeholder="https://s3.amazonaws.com 或 http://localhost:9000"
                  value={config.object_store?.endpoint ?? ''}
                  onChange={(e) => updateOs('endpoint', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Bucket</label>
                <input
                  type="text"
                  value={config.object_store?.bucket ?? 'pks-db'}
                  onChange={(e) => updateOs('bucket', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
            </div>

            {/* Prefix + Region */}
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Key Prefix</label>
                <input
                  type="text"
                  value={config.object_store?.prefix ?? 'cold'}
                  onChange={(e) => updateOs('prefix', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Region</label>
                <input
                  type="text"
                  placeholder="us-east-1"
                  value={config.object_store?.region ?? ''}
                  onChange={(e) => updateOs('region', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
            </div>

            {/* 凭据 */}
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Access Key ID</label>
                <input
                  type="text"
                  value={config.object_store?.access_key_id ?? ''}
                  onChange={(e) => updateOs('access_key_id', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-text-secondary">Secret Access Key</label>
                <input
                  type="password"
                  value={config.object_store?.secret_access_key ?? ''}
                  onChange={(e) => updateOs('secret_access_key', e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
                  placeholder="••••••••••••••••"
                />
              </div>
            </div>

            {/* allow_http */}
            <div className="flex items-center gap-2">
              <button
                onClick={() => config.object_store && updateOs('allow_http', !config.object_store.allow_http)}
                className={`rounded px-3 py-1.5 text-xs transition-colors ${config.object_store?.allow_http ? 'bg-warning/20 text-warning' : 'bg-bg-hover text-text-muted'}`}
              >
                {config.object_store?.allow_http ? 'ON' : 'OFF'}
              </button>
              <span className="text-xs text-text-muted">允许 HTTP（仅 MinIO 本地测试用，生产请用 HTTPS）</span>
            </div>

            {/* 连接测试 */}
            <div className="flex items-center gap-3">
              <button
                onClick={testConnection}
                disabled={testing}
                className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
              >
                {testing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <TestTube2 className="h-3.5 w-3.5" />}
                测试连接
              </button>
              {testResult && (
                <span className={`flex items-center gap-1 text-xs ${testResult.ok ? 'text-success' : 'text-danger'}`}>
                  {testResult.ok ? <CheckCircle2 className="h-3.5 w-3.5" /> : <XCircle className="h-3.5 w-3.5" />}
                  {testResult.message}
                </span>
              )}
            </div>
          </div>
        </section>
      )}

      {/* ═══════════════════════════════════════════
          区域 3 — RPC 存算分离（仅 cold_tier=rpc 时显示）
      ═══════════════════════════════════════════ */}
      {showRpc && (
        <section className="rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-5 py-3">
            <h2 className="text-sm font-medium text-text-primary">RPC 存储节点</h2>
            <p className="text-[11px] text-text-muted">指定接收冷块的存储节点 ID（存算分离模式）。</p>
          </div>
          <div className="p-5 space-y-4">
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-text-secondary">Target Node ID</label>
              <input
                type="number"
                min={0}
                value={config.rpc?.target_node ?? 0}
                onChange={(e) => updateRpc('target_node', Number(e.target.value))}
                className="w-32 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
              />
            </div>
          </div>
        </section>
      )}

      {/* ═══════════════════════════════════════════
          区域 4 — 冷层统计（只读）
      ═══════════════════════════════════════════ */}
      <section className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-5 py-3 flex items-center justify-between">
          <div>
            <h2 className="text-sm font-medium text-text-primary">冷层统计</h2>
            <p className="text-[11px] text-text-muted">
              当前后端: <code className="rounded bg-bg-panel px-1 py-0.5 font-mono text-text-secondary">{stats?.cold_tier ?? selectedTier ?? '-'}</code>
              {' · '}
              GC: {stats?.cold_gc_enabled ? (
                <span className="text-success">启用</span>
              ) : (
                <span className="text-text-muted">关闭</span>
              )}
            </p>
          </div>
          <button
            onClick={loadStats}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
          >
            <RefreshCw className="h-3 w-3" />
            刷新
          </button>
        </div>

        {statsLoading ? (
          <div className="flex items-center justify-center py-10">
            <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
          </div>
        ) : statsError ? (
          <div className="px-5 py-6 text-sm text-danger">{statsError}</div>
        ) : stats ? (
          <div className="p-5 space-y-5">
            {/* 总量卡片 */}
            <div className="grid grid-cols-4 gap-3">
              <StatCard title="Hot 块" value={String(stats.totals.hot_blocks)} sub={fmtBytes(stats.totals.hot_memory)} />
              <StatCard title="Warm 块" value={String(stats.totals.warm_blocks)} sub={fmtBytes(stats.totals.warm_memory)} />
              <StatCard title="Cold 块" value={String(stats.totals.cold_blocks)} sub={fmtBytes(stats.totals.memory_saved)} />
              <StatCard title="表数" value={String(stats.table_count)} sub={`${fmtBytes(stats.totals.hot_memory + stats.totals.warm_memory)} 总计`} />
            </div>

            {/* 操作累计 */}
            <div className="grid grid-cols-3 gap-3">
              <StatCard title="降级 (Hot→Warm)" value={String(stats.totals.demotions)} />
              <StatCard title="晋升 (Warm→Hot)" value={String(stats.totals.promotions)} />
              <StatCard title="淘汰 (Warm→Cold)" value={String(stats.totals.evictions)} />
            </div>

            {/* 图表（ECharts 第三波）：分层趋势（30s 采样，页面停留积累）+ per-table 分布 */}
            {tierSeries.length >= 2 && (
              <div className="rounded-lg border border-border bg-bg-panel p-3">
                <div className="mb-1 flex items-center justify-between">
                  <h3 className="text-xs font-medium text-text-secondary">分层块数趋势与迁移活动（30 分钟窗口）</h3>
                  <span className="text-[11px] text-text-muted">{tierSeries.length} / {MAX_TIER_POINTS} 采样点</span>
                </div>
                <EChart option={tierTrendOption} height={220} />
              </div>
            )}
            {stats.per_table.length > 0 && (
              <div className="rounded-lg border border-border bg-bg-panel p-3">
                <h3 className="mb-1 text-xs font-medium text-text-secondary">各表分层块分布（Top 15，按总块数）</h3>
                <EChart option={perTableOption} height={240} />
              </div>
            )}

            {/* 明细表 */}
            {stats.per_table.length > 0 && (
              <div className="overflow-hidden rounded-lg border border-border">
                <table className="w-full text-left text-xs">
                  <thead className="bg-bg-panel text-text-muted">
                    <tr>
                      <th className="px-3 py-2 font-medium">表</th>
                      <th className="px-3 py-2 font-medium text-right">Hot</th>
                      <th className="px-3 py-2 font-medium text-right">Warm</th>
                      <th className="px-3 py-2 font-medium text-right">Cold</th>
                      <th className="px-3 py-2 font-medium text-right">Hot 内存</th>
                      <th className="px-3 py-2 font-medium text-right">Warm 内存</th>
                      <th className="px-3 py-2 font-medium text-right">节省</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border">
                    {stats.per_table.map((row) => (
                      <tr key={row.table} className="hover:bg-bg-hover">
                        <td className="px-3 py-2 font-mono text-text-primary">{row.table}</td>
                        <td className="px-3 py-2 text-right tabular-nums">{row.hot_blocks}</td>
                        <td className="px-3 py-2 text-right tabular-nums">{row.warm_blocks}</td>
                        <td className="px-3 py-2 text-right tabular-nums">{row.cold_blocks}</td>
                        <td className="px-3 py-2 text-right tabular-nums text-text-secondary">{fmtBytes(row.hot_memory)}</td>
                        <td className="px-3 py-2 text-right tabular-nums text-text-secondary">{fmtBytes(row.warm_memory)}</td>
                        <td className="px-3 py-2 text-right tabular-nums text-success">{fmtBytes(row.memory_saved)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        ) : (
          <div className="px-5 py-10 text-center text-sm text-text-muted">暂无统计信息（表为空或后端不支持分层统计）</div>
        )}
      </section>
    </div>
  )
}

/* ─── 子组件 ─── */
function StatCard({ title, value, sub }: { title: string; value: string; sub?: string }) {
  return (
    <div className="rounded-lg border border-border bg-bg-panel p-3">
      <div className="text-[11px] text-text-muted">{title}</div>
      <div className="mt-1 text-lg font-semibold text-text-primary tabular-nums">{value}</div>
      {sub && <div className="mt-0.5 text-[11px] text-text-secondary">{sub}</div>}
    </div>
  )
}
