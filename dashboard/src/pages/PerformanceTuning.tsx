import { useState, useEffect, useCallback } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Gauge, Save, RefreshCw, Loader2, CheckCircle, AlertTriangle, Info, HardDrive } from 'lucide-react'
import { api, DEFAULT_BATCH_SIZE, getPerfConfig, setPerfConfig, type PerfConfig, type WalView } from '../lib/api'

/**
 * 性能调优面板
 *
 * 分四类参数：
 * 1. **存储引擎运行时旋钮**（bitcask）— 通过 GET/PUT /api/config 读写，3 个字段在运行时实际生效。
 * 2. **检索侧读参数**（hnsw/bm25/语义缓存）— 覆盖优先于自适应调参器。
 * 3. **WAL 与攒批窗口** — 独立端点 /api/wal 热调（下一批生效，重启回落构建期基线，不落盘）。
 * 4. **数据导入批次大小**（copy batch_size）— 会话级默认值，注入后续所有 import/foreign copy 请求体。
 * 5. **引擎只读常量**（pax BLOCK_SIZE、并行阈值、导出上限）— 不可在线修改，仅作透明展示。
 */

/* ─── bitcask 可调字段元数据 ─── */
const BITCASK_FIELDS: { key: string; label: string; desc: string; min: number; max: number }[] = [
  { key: 'region_size_mb', label: 'Region 大小 (MB)', desc: '单个 region 文件上限，影响写放大与合并频率', min: 8, max: 1024 },
  { key: 'gc_threshold_regions', label: 'GC 阈值 (region 数)', desc: '过期 region 达到此数量触发压缩回收', min: 1, max: 64 },
  { key: 'flush_interval_ms', label: '刷盘间隔 (ms)', desc: '内存缓冲写入磁盘的周期，越小越持久化、越大吞吐越高', min: 1, max: 10000 },
  { key: 'batch_buffer_kb', label: '批缓冲 (KB)', desc: '写入聚合缓冲（由 CAMAL 自适应调优器管理，此处仅作初始值展示，运行时被 tuner 覆盖）', min: 16, max: 4096 },
]

/* ─── WAL/攒批策略字段元数据（plan26 3.6）─── */
const WAL_FIELDS: {
  key: keyof Pick<WalView, 'max_batch' | 'max_wait_ms' | 'flush_bytes_threshold' | 'max_size'>
  label: string
  desc: string
  min: number
  max: number
  /** 0 = 解除覆盖回落构建期基线（flush_bytes_threshold 的 0 是合法值"禁用字节触发"，不解除） */
  zeroReleases: boolean
}[] = [
  { key: 'max_batch', label: '攒批上限 (条)', desc: '单批最大记录数，达到即 fsync；填 0 解除覆盖回落基线', min: 0, max: 100000, zeroReleases: true },
  { key: 'max_wait_ms', label: '攒批窗口 (ms)', desc: '最长等待时长，超过即强制 fsync；填 0 解除覆盖', min: 0, max: 1000, zeroReleases: true },
  { key: 'flush_bytes_threshold', label: '刷盘字节阈值 (B)', desc: '攒批字节数达到即 fsync（eMMC 擦除块对齐）；0 = 显式禁用字节触发（非解除）', min: 0, max: 1048576, zeroReleases: false },
  { key: 'max_size', label: '文件轮转阈值 (B)', desc: '单个 WAL 文件最大字节数，超过后轮转；填 0 解除覆盖', min: 0, max: 4294967296, zeroReleases: true },
]

/* ─── 引擎只读常量（编译期固定）─── */
const READONLY_CONSTANTS = [
  { label: 'PAX Block 大小', value: '1,024 行', note: '列存写缓冲轮转粒度（block.rs）' },
  { label: '并行扫描阈值', value: '4 blocks', note: 'block 数 ≥ 阈值时启用 rayon 并行（pax_parallel.rs）' },
  { label: '导出行数上限', value: '1,000,000', note: '单次 export 最大行数（export.rs MAX_EXPORT_LIMIT）' },
]

/* ─── §十 性能调优字段小组件 ─── */

function PerfNumberField({
  label,
  value,
  min,
  max,
  onChange,
  hint,
}: {
  label: string
  value: number
  min: number
  max: number
  onChange: (v: number) => void
  hint?: string
}) {
  return (
    <div>
      <label className="block text-xs font-medium text-text-primary">{label}</label>
      <input
        type="number"
        min={min}
        max={max}
        value={value}
        onChange={(e) => onChange(Math.max(min, Math.min(max, Number(e.target.value))))}
        className="mt-1 w-full rounded border border-border bg-bg-panel px-2 py-1 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
      />
      {hint && <p className="mt-0.5 text-[10px] text-text-muted">{hint}</p>}
    </div>
  )
}

function PerfToggle({
  label,
  desc,
  checked,
  onChange,
}: {
  label: string
  desc: string
  checked: boolean
  onChange: (v: boolean) => void
}) {
  return (
    <label className="flex cursor-pointer items-start gap-2 rounded-lg border border-border bg-bg-panel px-3 py-2 hover:bg-bg-hover">
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        className="mt-0.5 accent-accent"
      />
      <div className="min-w-0">
        <div className="text-xs font-medium text-text-primary">{label}</div>
        <div className="text-[10px] text-text-muted">{desc}</div>
      </div>
    </label>
  )
}

export default function PerformanceTuning() {
  const [config, setConfig] = useState<Record<string, any>>({})
  // §十 性能调优配置（8 字段，覆盖 batch_size + 7 高级参数）
  const [perf, setPerf] = useState<PerfConfig>(getPerfConfig())
  const [perfSaved, setPerfSaved] = useState(false)

  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [persist, setPersist] = useState(true)

  const [result, setResult] = useState<any>(null)
  // plan26 3.6：WAL/攒批策略（独立 /api/wal 端点，不落盘）
  const [wal, setWal] = useState<WalView | null>(null)
  const [walDraft, setWalDraft] = useState<Record<string, number>>({})
  const [walSaving, setWalSaving] = useState(false)
  const [walSaved, setWalSaved] = useState(false)


  // ── 数据加载（plan31 3.3：服务端状态 useQuery 化）──
  const configQuery = useQuery({
    queryKey: ['config'],
    queryFn: () => api.getConfig().then((r) => r.data.config || {}),
    // 编辑器语义：不自动刷新，保存后 refetch
  })
  const walQuery = useQuery({
    queryKey: ['wal'],
    queryFn: () => api.getWal().then((r) => r.data as WalView),
    retry: false, // WAL/攒批策略失败不阻塞主配置面（原独立加载同语义）
  })

  useEffect(() => {
    if (configQuery.data) setConfig(configQuery.data)
  }, [configQuery.data])

  useEffect(() => {
    const w = walQuery.data
    if (w) {
      setWal(w)
      setWalDraft({
        max_batch: w.max_batch ?? 0,
        max_wait_ms: w.max_wait_ms ?? 0,
        flush_bytes_threshold: w.flush_bytes_threshold ?? 0,
        max_size: w.max_size ?? 0,
      })
    }
  }, [walQuery.data])

  const loading = configQuery.isPending
  const error = configQuery.error?.message || ''
  const walError = walQuery.error?.message || ''

  const load = useCallback(() => {
    configQuery.refetch()
    walQuery.refetch()
  }, [configQuery, walQuery])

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
      setResult({ applied: false, error: e.message })
    } finally {
      setSaving(false)
    }
  }

  function reload() {
    api.reloadConfig().then(() => load()).catch(() => load())
  }

  function updateBitcask(field: string, value: number) {
    setConfig((prev) => ({
      ...prev,
      bitcask: { ...(prev.bitcask || {}), [field]: value },
    }))
  }

  // plan26 2a/2b/2c：读侧热调参数（与 bitcask 同走 PUT /api/config 统一保存）
  function updateNested(section: string, field: string, value: number) {
    setConfig((prev) => ({
      ...prev,
      [section]: { ...(prev[section] || {}), [field]: value },
    }))
  }

  // §十 应用全部性能调优参数（写入 localStorage + 同步 batch_size 旧键）
  function applyPerf() {
    setPerfConfig(perf)
    setPerfSaved(true)
    setTimeout(() => setPerfSaved(false), 3000)
  }

  function resetPerf() {
    const defaults: PerfConfig = {
      batch_size: DEFAULT_BATCH_SIZE,
      parallelism: 4,
      buffer_mb: 64,
      memory_limit_mb: 1024,
      index_strategy: 'realtime',
      enable_compression: true,
      enable_vectorized_write: true,
      enable_encryption: false,
      enable_checksum: false,
    }
    setPerf(defaults)
    setPerfConfig(defaults)
  }

  function updatePerf<K extends keyof PerfConfig>(key: K, value: PerfConfig[K]) {
    setPerf((prev) => ({ ...prev, [key]: value }))
  }

  // plan26 3.6：WAL/攒批热调保存（仅提交有草稿值的字段）
  async function saveWal() {
    setWalSaving(true)
    setWalSaved(false)
    try {
      await api.putWal({
        max_batch: walDraft.max_batch,
        max_wait_ms: walDraft.max_wait_ms,
        flush_bytes_threshold: walDraft.flush_bytes_threshold,
        max_size: walDraft.max_size,
      })
      // 回读生效值
      const r = await api.getWal()
      const w = r.data
      setWal(w)
      setWalDraft({
        max_batch: w.max_batch ?? 0,
        max_wait_ms: w.max_wait_ms ?? 0,
        flush_bytes_threshold: w.flush_bytes_threshold ?? 0,
        max_size: w.max_size ?? 0,
      })
      setWalSaved(true)
      setTimeout(() => setWalSaved(false), 3000)
    } catch (e: any) {
      walQuery.refetch()
    } finally {
      setWalSaving(false)
    }
  }

  if (loading) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
      </div>
    )
  }

  const bitcask = (config.bitcask || {}) as Record<string, number>
  const hnsw = (config.hnsw || {}) as Record<string, number>
  const bm25 = (config.bm25 || {}) as Record<string, number>
  const semanticCache = (config.semantic_cache || {}) as Record<string, number>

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
          <p className="text-[11px] text-text-muted">3 个字段在运行时即时生效；batch_buffer_kb 由 CAMAL 自适应调优器接管（静态值仅作初始参考）</p>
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

      {/* ①b 检索侧读侧热调参数（plan26 2a/2b/2c 接线） */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="border-b border-border px-4 py-2.5">
          <h2 className="text-sm font-medium text-text-primary">检索侧读参数</h2>
          <p className="text-[11px] text-text-muted">4 个读侧参数即时生效；保存走同一 PUT /api/config（管理员覆盖优先于自适应调参器）</p>
        </div>
        <div className="grid grid-cols-1 gap-3 px-4 py-3 sm:grid-cols-2 lg:grid-cols-4">
          <PerfNumberField label="HNSW ef_search" value={hnsw.ef_search ?? 100} min={1} max={4096}
            onChange={(v) => updateNested('hnsw', 'ef_search', v)}
            hint="查询搜索宽度。覆盖优先于 Ada-ef 动态基线（plan26 2b）" />
          <PerfNumberField label="BM25 k1" value={bm25.k1 ?? 1.5} min={0.1} max={2.0}
            onChange={(v) => updateNested('bm25', 'k1', Number(v.toFixed(2)))}
            hint="词频饱和度。覆盖优先于 auto_tune（plan26 2b）" />
          <PerfNumberField label="BM25 b" value={bm25.b ?? 0.75} min={0} max={1}
            onChange={(v) => updateNested('bm25', 'b', Number(v.toFixed(2)))}
            hint="文档长度归一化 [0,1]（plan26 2b）" />
          <PerfNumberField label="语义缓存 max_entries" value={semanticCache.max_entries ?? 1000} min={1} max={1000000}
            onChange={(v) => updateNested('semantic_cache', 'max_entries', v)}
            hint="缓存容量上限。覆盖优先于 λ-Tune 调参基线（plan26 2c）" />
        </div>
      </div>

      {/* ①c WAL 与攒批窗口（plan26 3.6：独立 /api/wal 热调） */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
          <div>
            <h2 className="flex items-center gap-1.5 text-sm font-medium text-text-primary">
              <HardDrive className="h-3.5 w-3.5 text-accent" /> WAL 与攒批窗口
            </h2>
            <p className="text-[11px] text-text-muted">
              Group Commit 攒批参数热调（下一批生效，重启回落构建期基线，不落盘）；仅分布式入口（SharedWal）形态可调
            </p>
          </div>
          <div className="flex items-center gap-2">
            {wal && (
              <span className={`rounded-full px-2 py-0.5 text-[10px] ${wal.running ? 'bg-success/10 text-success' : 'bg-bg-hover text-text-muted'}`}>
                {wal.running ? '运行中' : '未接入'}
              </span>
            )}
            <button onClick={saveWal} disabled={walSaving || !wal?.running}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {walSaving ? <Loader2 className="h-3 w-3 animate-spin" /> : walSaved ? <CheckCircle className="h-3 w-3" /> : <Save className="h-3 w-3" />}
              {walSaved ? '已生效' : '应用热调'}
            </button>
          </div>
        </div>
        {walError && <p className="px-4 pt-2 text-xs text-danger">{walError}</p>}
        {!wal ? (
          <div className="flex items-center justify-center py-6">
            <Loader2 className="h-4 w-4 animate-spin text-text-muted" />
          </div>
        ) : !wal.running ? (
          <div className="flex items-start gap-1.5 px-4 py-3 text-[11px] text-text-muted">
            <Info className="mt-px h-3 w-3 shrink-0" />
            <span>{wal.message || '当前部署形态无本地 Group Commit WAL（嵌入式/单机无分布式入口），无可调参数。'}</span>
          </div>
        ) : (
          <div className="divide-y divide-border">
            {WAL_FIELDS.map((f) => (
              <div key={f.key} className="flex items-center justify-between gap-4 px-4 py-3">
                <div className="min-w-0">
                  <div className="text-xs font-medium text-text-primary">{f.label}</div>
                  <div className="text-[11px] text-text-muted">{f.desc}</div>
                </div>
                <input
                  type="number"
                  min={f.min}
                  max={f.max}
                  value={walDraft[f.key] ?? 0}
                  onChange={(e) => setWalDraft((prev) => ({ ...prev, [f.key]: Math.max(f.min, Math.min(f.max, Number(e.target.value))) }))}
                  className="w-32 shrink-0 rounded border border-border bg-bg-panel px-2 py-1 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
                />
              </div>
            ))}
          </div>
        )}
        {wal?.running && (
          <div className="flex items-start gap-1.5 border-t border-border px-4 py-2 text-[11px] text-text-muted">
            <Info className="mt-px h-3 w-3 shrink-0" />
            <span>
              A 类读侧参数：max_batch / max_wait_ms / max_size 填 0 = 解除覆盖回落构建期基线；
              flush_bytes_threshold 的 0 是合法值（显式禁用字节触发），不是解除。
              Raft 日志按 shard 独立攒批，当前无统一注册表，不提供运行时热调。
            </span>
          </div>
        )}
      </div>

      {/* ② 数据导入 §十 性能调优（基本参数 + 高级开关） */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
          <div>
            <h2 className="text-sm font-medium text-text-primary">数据导入性能调优</h2>
            <p className="text-[11px] text-text-muted">§十 8 项参数：单批写入行数、并行度、内存/缓冲、索引策略 + 4 高级开关；注入后续导入/复制请求</p>
          </div>
          <div className="flex items-center gap-2">
            <button onClick={applyPerf}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover">
              <Save className="h-3 w-3" /> 应用到本会话
            </button>
            <button onClick={resetPerf}
              className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
              恢复默认
            </button>
            {perfSaved && (
              <span className="flex items-center gap-1 text-xs text-success">
                <CheckCircle className="h-3 w-3" /> 已设置
              </span>
            )}
          </div>
        </div>

        {/* 基本参数 */}
        <div className="grid grid-cols-1 gap-3 px-4 py-3 sm:grid-cols-2">
          <PerfNumberField label="单批写入行数 (batch_size)" value={perf.batch_size} min={1} max={1_000_000}
            onChange={(v) => updatePerf('batch_size', v)}
            hint="CopyEngine 单批写入行数（防 OOM 分批粒度）。默认 10,000" />
          <PerfNumberField label="并行度 (parallelism)" value={perf.parallelism} min={1} max={64}
            onChange={(v) => updatePerf('parallelism', v)}
            hint="Arrow 解码并行线程数（写入仍串行因表级 2PL 锁）。默认 4" />
          <PerfNumberField label="缓冲区 (buffer_mb)" value={perf.buffer_mb} min={1} max={65536}
            onChange={(v) => updatePerf('buffer_mb', v)}
            hint="复制引擎缓冲区大小（MB）。默认 64" />
          <PerfNumberField label="内存限制 (memory_limit_mb)" value={perf.memory_limit_mb} min={1} max={1048576}
            onChange={(v) => updatePerf('memory_limit_mb', v)}
            hint="超限后强制分批写入（MB）。默认 1024" />
        </div>

        {/* 索引策略 + 高级开关 */}
        <div className="grid grid-cols-1 gap-3 border-t border-border px-4 py-3 sm:grid-cols-2">
          <div>
            <label className="block text-xs font-medium text-text-primary">索引策略 (index_strategy)</label>
            <select value={perf.index_strategy}
              onChange={(e) => updatePerf('index_strategy', e.target.value as PerfConfig['index_strategy'])}
              className="mt-1 w-full rounded border border-border bg-bg-panel px-2 py-1 text-xs text-text-primary focus:border-accent focus:outline-none">
              <option value="realtime">实时索引（写入即建，默认）</option>
              <option value="rebuild">导入后重建</option>
              <option value="none">不建索引</option>
            </select>
            <p className="mt-0.5 text-[10px] text-text-muted">大表批量导入可选 rebuild 以减少写入开销</p>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-2 border-t border-border px-4 py-3 sm:grid-cols-2 lg:grid-cols-4">
          <PerfToggle label="启用压缩" desc="parquet ZSTD 导出 + 写入压缩" checked={perf.enable_compression}
            onChange={(v) => updatePerf('enable_compression', v)} />
          <PerfToggle label="向量化写入" desc="批量构造值，跳过 per-row HashMap" checked={perf.enable_vectorized_write}
            onChange={(v) => updatePerf('enable_vectorized_write', v)} />
          <PerfToggle label="数据加密" desc="写入前对 String 值 SM4-CBC 加密" checked={perf.enable_encryption}
            onChange={(v) => updatePerf('enable_encryption', v)} />
          <PerfToggle label="校验和" desc="每批写入后计算 CRC32 并记日志" checked={perf.enable_checksum}
            onChange={(v) => updatePerf('enable_checksum', v)} />
        </div>

        <div className="flex items-start gap-1.5 border-t border-border px-4 py-2 text-[11px] text-text-muted">
          <Info className="mt-px h-3 w-3 shrink-0" />
          <span>以上参数为浏览器本地存储，注入后续 importExecute / foreignCopy / migrationExecute / taskCreate 请求体；不影响已运行的任务。非法值由后端钳制到安全范围。</span>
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
