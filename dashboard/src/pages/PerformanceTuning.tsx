import { useState, useEffect, useCallback } from 'react'
import { Gauge, Save, RefreshCw, Loader2, CheckCircle, AlertTriangle, Info } from 'lucide-react'
import { api, getBatchSize, setBatchSize, DEFAULT_BATCH_SIZE } from '../lib/api'

/**
 * 性能调优面板
 *
 * 分三类参数：
 * 1. **存储引擎运行时旋钮**（bitcask）— 通过 GET/PUT /api/config 读写，3 个字段在运行时实际生效。
 * 2. **数据导入批次大小**（copy batch_size）— 会话级默认值，注入后续所有 import/foreign copy 请求体。
 * 3. **引擎只读常量**（pax BLOCK_SIZE、并行阈值、导出上限）— 不可在线修改，仅作透明展示。
 */

/* ─── bitcask 可调字段元数据 ─── */
const BITCASK_FIELDS: { key: string; label: string; desc: string; min: number; max: number }[] = [
  { key: 'region_size_mb', label: 'Region 大小 (MB)', desc: '单个 region 文件上限，影响写放大与合并频率', min: 8, max: 1024 },
  { key: 'gc_threshold_regions', label: 'GC 阈值 (region 数)', desc: '过期 region 达到此数量触发压缩回收', min: 1, max: 64 },
  { key: 'flush_interval_ms', label: '刷盘间隔 (ms)', desc: '内存缓冲写入磁盘的周期，越小越持久化、越大吞吐越高', min: 1, max: 10000 },
  { key: 'batch_buffer_kb', label: '批缓冲 (KB)', desc: '写入聚合缓冲（注：当前版本热更新暂未接线，仅记录）', min: 16, max: 4096 },
]

/* ─── 引擎只读常量（编译期固定）─── */
const READONLY_CONSTANTS = [
  { label: 'PAX Block 大小', value: '1,024 行', note: '列存写缓冲轮转粒度（block.rs）' },
  { label: '并行扫描阈值', value: '4 blocks', note: 'block 数 ≥ 阈值时启用 rayon 并行（pax_parallel.rs）' },
  { label: '导出行数上限', value: '1,000,000', note: '单次 export 最大行数（export.rs MAX_EXPORT_LIMIT）' },
]

export default function PerformanceTuning() {
  const [config, setConfig] = useState<Record<string, any>>({})
  const [batchSize, setBatchSizeState] = useState(getBatchSize())
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [persist, setPersist] = useState(true)
  const [error, setError] = useState('')
  const [result, setResult] = useState<any>(null)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const resp = await api.getConfig()
      setConfig(resp.data.config || {})
      setError('')
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => { load() }, [load])

  async function save() {
    setSaving(true)
    setSaved(false)
    setResult(null)
    try {
      const resp = await api.putConfig(config, persist)
      setResult(resp.data)
      setSaved(true)
      setTimeout(() => setSaved(false), 5000)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setSaving(false)
    }
  }

  function reload() {
    api.reloadConfig().then(() => load()).catch((e: any) => setError(e.message))
  }

  function updateBitcask(field: string, value: number) {
    setConfig((prev) => ({
      ...prev,
      bitcask: { ...(prev.bitcask || {}), [field]: value },
    }))
  }

  function applyBatchSize() {
    setBatchSize(batchSize)
    setSaved(true)
    setTimeout(() => setSaved(false), 3000)
  }

  function resetBatchSize() {
    setBatchSizeState(DEFAULT_BATCH_SIZE)
    setBatchSize(DEFAULT_BATCH_SIZE)
  }

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
      </div>
    )
  }

  const bitcask = (config.bitcask || {}) as Record<string, number>

  return (
    <div className="animate-fade-in space-y-4">
      {/* 头部 */}
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Gauge className="h-5 w-5 text-accent" /> 性能调优
        </h1>
        <div className="flex items-center gap-2">
          <label className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary cursor-pointer hover:bg-bg-hover">
            <input type="checkbox" checked={persist} onChange={(e) => setPersist(e.target.checked)} className="accent-accent" />
            落盘
          </label>
          <button onClick={reload} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" /> 重载
          </button>
          <button onClick={save} disabled={saving}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {saving ? <Loader2 className="h-3 w-3 animate-spin" /> : saved ? <CheckCircle className="h-3 w-3" /> : <Save className="h-3 w-3" />}
            {saved ? '已保存' : '保存配置'}
          </button>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}

      {/* 保存结果 */}
      {result && (
        <div className={`rounded-lg border px-3 py-2 text-xs ${result.applied ? 'border-success/30 bg-success/5 text-success' : 'border-danger/30 bg-danger/5 text-danger'}`}>
          {result.applied ? '存储引擎参数已应用' : '应用失败'}
          {result.persisted ? ' · 已落盘' : result.persist_error ? ` · 落盘失败: ${result.persist_error}` : ''}
        </div>
      )}

      {/* ① 存储引擎运行时旋钮 */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-4 py-2.5">
          <h2 className="text-sm font-medium text-text-primary">Bitcask 存储引擎</h2>
          <p className="text-[11px] text-text-muted">3 个字段在运行时即时生效；batch_buffer_kb 仅记录（接线中）</p>
        </div>
        <div className="divide-y divide-border">
          {BITCASK_FIELDS.map((f) => {
            const val = typeof bitcask[f.key] === 'number' ? bitcask[f.key] : 0
            return (
              <div key={f.key} className="flex items-center justify-between gap-4 px-4 py-3">
                <div className="min-w-0">
                  <div className="text-xs font-medium text-text-primary">{f.label}</div>
                  <div className="text-[11px] text-text-muted">{f.desc}</div>
                </div>
                <input
                  type="number"
                  min={f.min}
                  max={f.max}
                  value={val}
                  onChange={(e) => updateBitcask(f.key, Number(e.target.value))}
                  className="w-32 shrink-0 rounded border border-border bg-bg-panel px-2 py-1 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
            )
          })}
        </div>
      </div>

      {/* ② 数据导入批次大小（会话级默认）*/}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-4 py-2.5">
          <h2 className="text-sm font-medium text-text-primary">数据导入批次大小</h2>
          <p className="text-[11px] text-text-muted">CopyEngine 单批写入行数（防 OOM 分批粒度），注入后续导入/复制请求</p>
        </div>
        <div className="px-4 py-3">
          <div className="flex items-center gap-3">
            <input
              type="number"
              min={100}
              max={1_000_000}
              value={batchSize}
              onChange={(e) => setBatchSizeState(Math.max(1, Number(e.target.value)))}
              className="w-40 rounded border border-border bg-bg-panel px-2 py-1 text-right text-sm font-mono text-text-primary focus:border-accent focus:outline-none"
            />
            <span className="text-xs text-text-muted">行 / 批</span>
            <button onClick={applyBatchSize}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover">
              <Save className="h-3 w-3" /> 应用到本会话
            </button>
            <button onClick={resetBatchSize}
              className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
              恢复默认 ({DEFAULT_BATCH_SIZE.toLocaleString()})
            </button>
            {saved && (
              <span className="flex items-center gap-1 text-xs text-success">
                <CheckCircle className="h-3 w-3" /> 已设置
              </span>
            )}
          </div>
          <div className="mt-2 flex items-start gap-1.5 text-[11px] text-text-muted">
            <Info className="mt-px h-3 w-3 shrink-0" />
            <span>较小值降低内存峰值但增加写入轮次；较大值提升吞吐但占用更多内存。默认 {DEFAULT_BATCH_SIZE.toLocaleString()}。此值为浏览器本地存储，不影响已运行的任务。</span>
          </div>
        </div>
      </div>

      {/* ③ 引擎只读常量 */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-4 py-2.5">
          <h2 className="text-sm font-medium text-text-primary">引擎常量（只读）</h2>
          <p className="text-[11px] text-text-muted">编译期固定，无法在线修改</p>
        </div>
        <div className="grid grid-cols-1 gap-2 p-3 sm:grid-cols-3">
          {READONLY_CONSTANTS.map((c) => (
            <div key={c.label} className="rounded-lg border border-border bg-bg-panel px-3 py-2">
              <div className="text-[11px] text-text-muted">{c.label}</div>
              <div className="font-mono text-sm text-text-primary">{c.value}</div>
              <div className="mt-0.5 text-[10px] text-text-muted">{c.note}</div>
            </div>
          ))}
        </div>
      </div>

      {/* 调优提示 */}
      <div className="flex items-start gap-2 rounded-lg border border-info/30 bg-info/5 px-3 py-2 text-xs text-info">
        <AlertTriangle className="mt-px h-3.5 w-3.5 shrink-0" />
        <div>
          <strong>调优建议：</strong>
          高频小写入场景可调小 <code className="rounded bg-bg-hover px-1">flush_interval_ms</code>（如 5ms）以降低延迟；
          批量导入场景可调大 <code className="rounded bg-bg-hover px-1">batch_size</code>（如 50,000）与
          <code className="rounded bg-bg-hover px-1">region_size_mb</code>（如 128）以提升吞吐。
          极端参数可能导致内存压力或写放大，建议小步调整后观测。
        </div>
      </div>
    </div>
  )
}
