import { useState, useEffect, useCallback } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Settings, Save, RefreshCw, Loader2, CheckCircle, FileText, AlertTriangle, Camera, Upload, GitCompare, History, Download } from 'lucide-react'
import { api } from '../lib/api'

/* ─── 来源层徽标（plan26 3.2：GET /api/config/effective）─── */
type FieldSource = 'default' | 'toml|env' | 'runtime' | 'unknown'
const SOURCE_STYLE: Record<string, string> = {
  default: 'bg-bg-hover text-text-muted',
  'toml|env': 'bg-accent-dim text-accent',
  runtime: 'bg-success/15 text-success',
}
const SOURCE_TITLE: Record<string, string> = {
  default: '默认值（未被任何层覆盖）',
  'toml|env': '来自 pks.toml 或环境变量（加载时已合并，运行时不可区分）',
  runtime: '运行时热切换值（PUT /api/config 或原子覆盖）',
}
function SourceBadge({ source }: { source: FieldSource }) {
  if (source === 'unknown') return null
  return (
    <span
      title={SOURCE_TITLE[source] || source}
      className={`shrink-0 rounded px-1 py-px text-[9px] leading-tight ${SOURCE_STYLE[source] || ''}`}
    >
      {source === 'toml|env' ? 'file' : source}
    </span>
  )
}

/* ─── 字段元数据 ─── */
const SECTION_META: Record<string, { title: string; desc: string }> = {
  bitcask: { title: 'Bitcask 存储引擎', desc: 'LSM 存储引擎参数' },
  bm25: { title: 'BM25 全文检索', desc: '全文检索相关性评分参数' },
  embed: { title: 'Embedding 嵌入', desc: '向量嵌入服务配置' },
  hnsw: { title: 'HNSW 向量索引', desc: '分层可导航小世界图索引参数' },
  learning: { title: '学习率（预留）', desc: '纯预留段：自学习模块学习率当前未接线运行时（无消费点），修改不生效' },
  plugins: { title: '插件开关', desc: '功能模块启用/禁用' },
  security: { title: '安全', desc: 'TLS 与密钥安全配置' },
  semantic_cache: { title: '语义缓存', desc: '语义相似度缓存参数' },
  version: { title: '版本', desc: '配置版本号' },
}

type FieldValue = string | number | boolean | object | null

function isNested(v: FieldValue): v is Record<string, FieldValue> {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
}

/* ─── 校验规则（镜像后端 PksConfig::validate()，src/config/mod.rs）───
 * 后端是最终事实源；此处镜像仅为提前拦截，让用户在提交前看到错误。
 * 两边规则须同步维护。 */
function validateConfig(config: Record<string, any>): string[] {
  const errors: string[] = []
  const num = (section: string, field: string): number | undefined => {
    const v = config[section]?.[field]
    return typeof v === 'number' ? v : undefined
  }
  const str = (section: string, field: string): string | undefined => {
    const v = config[section]?.[field]
    return typeof v === 'string' ? v : undefined
  }

  const region = num('bitcask', 'region_size_mb')
  if (region !== undefined) {
    if (region <= 0) errors.push('bitcask.region_size_mb 必须大于 0')
    if (region > 4096) errors.push(`bitcask.region_size_mb=${region} 超出上限 4096`)
  }
  const rls = str('security', 'rls_mode')
  if (rls !== undefined && !['off', 'owner', 'strict'].includes(rls)) {
    errors.push(`security.rls_mode 非法值 '${rls}'（合法：off | owner | strict）`)
  }
  const m = num('hnsw', 'm')
  if (m !== undefined) {
    if (m <= 0) errors.push('hnsw.m 必须大于 0')
    if (m > 512) errors.push(`hnsw.m=${m} 超出上限 512（内存消耗过大）`)
  }
  const k1 = num('bm25', 'k1')
  if (k1 !== undefined && k1 <= 0) errors.push('bm25.k1 必须大于 0')
  const b = num('bm25', 'b')
  if (b !== undefined && (b < 0 || b > 1)) errors.push('bm25.b 必须在 [0, 1] 范围内')
  const entries = num('semantic_cache', 'max_entries')
  if (entries !== undefined) {
    if (entries <= 0) errors.push('semantic_cache.max_entries 必须大于 0')
    if (entries > 1_000_000) errors.push(`semantic_cache.max_entries=${entries} 超出上限 1000000`)
  }
  return errors
}

/* ─── 组件 ─── */
export default function Config() {
  const [config, setConfig] = useState<Record<string, any>>({})
  const [fileInfo, setFileInfo] = useState<{ path: string; exists: boolean } | null>(null)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [persist, setPersist] = useState(true)
  const [error, setError] = useState('')
  const [result, setResult] = useState<any>(null)

  // 来源层（plan26 3.2）：失败静默降级——徽标是增强信息，不阻塞配置管理
  const [sources, setSources] = useState<Record<string, FieldSource>>({})
  const [runtimeOverrides, setRuntimeOverrides] = useState<string[]>([])

  // ── 数据加载（plan31 3.3：服务端状态走 useQuery） ──
  const configQuery = useQuery({
    queryKey: ['config'],
    queryFn: () => api.getConfig().then((r) => r.data),
    // 配置是编辑器：不自动刷新，保存后 refetch（避免覆盖编辑中的表单）
  })
  const effQuery = useQuery({
    queryKey: ['config-effective'],
    queryFn: () => api.getEffectiveConfig().then((r) => r.data),
    retry: false,
  })

  // 查询结果同步到本地编辑态（返回/保存后刷新时）
  useEffect(() => {
    if (configQuery.data) {
      setConfig(configQuery.data.config)
      setFileInfo(configQuery.data.file)
    }
  }, [configQuery.data])

  // 来源徽标（失败静默——徽标是增强信息）
  useEffect(() => {
    if (effQuery.data) {
      const map: Record<string, FieldSource> = {}
      for (const [path, info] of Object.entries(effQuery.data.fields || {})) {
        map[path] = (info as any)?.source ?? 'unknown'
      }
      setSources(map)
      setRuntimeOverrides(
        (effQuery.data.runtime_overrides || []).map((o: any) => o.field as string),
      )
    }
  }, [effQuery.data])

  const loading = configQuery.isPending
  const configError = configQuery.error?.message || ''

  const load = useCallback(() => {
    configQuery.refetch()
    effQuery.refetch()
  }, [configQuery, effQuery])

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

  async function reload() {
    try {
      const resp = await api.reloadConfig()
      setResult(resp.data)
      load()
    } catch (e: any) {
      setError(e.message)
    }
  }

  // ── 快照导出/导入 + 漂移 + 变更历史（plan26 阶段 5） ──
  const [snapBusy, setSnapBusy] = useState('')
  const [snapMsg, setSnapMsg] = useState('')
  const [importPreview, setImportPreview] = useState<any>(null)
  const [drift, setDrift] = useState<any>(null)
  const [driftError, setDriftError] = useState('')
  const [changes, setChanges] = useState<any[]>([])
  const [changesError, setChangesError] = useState('')

  async function exportSnapshot() {
    setSnapBusy('export')
    setSnapMsg('')
    try {
      const resp = await api.getConfigSnapshot()
      // 下载为 JSON 文件（浏览器本地生成，不经服务端文件系统）
      const blob = new Blob([JSON.stringify(resp.data, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `pks-config-snapshot-${new Date().toISOString().replace(/[:.]/g, '-')}.json`
      a.click()
      URL.revokeObjectURL(url)
      setSnapMsg(`快照已导出（格式 v${resp.data.snapshot_format_version}，锚定当前运行时状态）`)
    } catch (e: any) { setSnapMsg(`导出失败：${e.message}`) }
    finally { setSnapBusy('') }
  }

  async function importSnapshotFile(file: File, apply: boolean) {
    setSnapBusy(apply ? 'apply' : 'preview')
    setSnapMsg('')
    setImportPreview(null)
    try {
      const text = await file.text()
      const snapshot = JSON.parse(text)
      const resp = await api.postConfigSnapshot(snapshot, apply)
      if (!apply) {
        setImportPreview(resp.data)
      } else {
        setSnapMsg(`已导入：${resp.data.changed_fields} 个字段变更（${resp.data.applied_fields?.length ?? 0} 热调生效${resp.data.failed_fields?.length ? `，${resp.data.failed_fields.length} 拒绝` : ''}）——持久化请再点"保存+落盘"`)
        load()
      }
    } catch (e: any) { setSnapMsg(`导入失败：${e.message}`) }
    finally { setSnapBusy('') }
  }

  function loadDrift() {
    setDriftError('')
    api.getConfigDrift()
      .then((r) => setDrift(r.data))
      .catch((e) => setDriftError(e.message))
  }

  function loadChanges() {
    setChangesError('')
    api.auditLog(50, 'pks_config')
      .then((r) => setChanges(r.data?.entries || []))
      .catch((e) => setChangesError(e.message))
  }

  function updateField(section: string, field: string, value: FieldValue) {
    setConfig((prev) => {
      const s = prev[section]
      if (isNested(s)) return { ...prev, [section]: { ...s, [field]: value } }
      return { ...prev, [section]: value }
    })
  }

  function updateNested(section: string, parent: string, field: string, value: FieldValue) {
    setConfig((prev) => {
      const s = prev[section]
      if (!isNested(s)) return prev
      const p = s[parent]
      if (!isNested(p)) return { ...prev, [section]: { ...s, [parent]: value } }
      return { ...prev, [section]: { ...s, [parent]: { ...p, [field]: value } } }
    })
  }

  if (loading) return <div className="flex h-full items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
  if (error && Object.keys(config).length === 0) return <div className="flex h-full items-center justify-center text-danger">{error || configError}</div>

  const sections = Object.entries(config).filter(([k]) => k !== 'version')
  const validationErrors = validateConfig(config)

  return (
    <div className="animate-fade-in space-y-4">
      {/* 头部 */}
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Settings className="h-5 w-5 text-accent" /> 配置管理
        </h1>
        <div className="flex items-center gap-2">
          <label className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary cursor-pointer hover:bg-bg-hover">
            <input type="checkbox" checked={persist} onChange={(e) => setPersist(e.target.checked)} className="accent-accent" />
            落盘
          </label>
          <button onClick={reload} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" /> 重载
          </button>
          <button onClick={save} disabled={saving || validationErrors.length > 0}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {saving ? <Loader2 className="h-3 w-3 animate-spin" /> : saved ? <CheckCircle className="h-3 w-3" /> : <Save className="h-3 w-3" />}
            {saved ? '已保存' : '保存'}
          </button>
        </div>
      </div>

      {/* 文件状态 */}
      {fileInfo && (
        <div className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-xs ${fileInfo.exists ? 'border-success/30 bg-success/5 text-success' : 'border-warning/30 bg-warning/5 text-warning'}`}>
          {fileInfo.exists ? <CheckCircle className="h-3.5 w-3.5" /> : <AlertTriangle className="h-3.5 w-3.5" />}
          <FileText className="h-3.5 w-3.5" />
          <code className="flex-1">{fileInfo.path}</code>
          <span>{fileInfo.exists ? '已存在' : '不存在（勾选"落盘"保存后创建）'}</span>
        </div>
      )}

      {error && <p className="text-sm text-danger">{error || configError}</p>}

      {/* 管理员原子覆盖警告：runtime 层压制配置基线（plan26 3.2） */}
      {runtimeOverrides.length > 0 && (
        <div className="flex items-start gap-2 rounded-lg border border-warning/30 bg-warning/5 px-3 py-2 text-xs text-warning">
          <AlertTriangle className="mt-px h-3.5 w-3.5 shrink-0" />
          <span>
            以下字段被管理员运行时原子覆盖，实际生效值压过下方配置基线（自适应调参基线同步被压制）：
            <code className="mx-1 rounded bg-warning/10 px-1">{runtimeOverrides.join('、')}</code>
            ，重启后回落到配置文件值。
          </span>
        </div>
      )}

      {/* 本地校验（镜像后端 validate()，提交前拦截） */}
      {validationErrors.length > 0 && (
        <div className="rounded-lg border border-danger/30 bg-danger/5 p-3 text-xs text-danger">
          <div className="mb-1 flex items-center gap-1.5 font-medium">
            <AlertTriangle className="h-3.5 w-3.5" />
            配置校验未通过（{validationErrors.length} 项），保存已禁用
          </div>
          <ul className="list-disc space-y-0.5 pl-5">
            {validationErrors.map((msg) => <li key={msg}>{msg}</li>)}
          </ul>
        </div>
      )}

      {/* 保存结果 */}
      {result && (
        <div className={`rounded-lg border px-3 py-2 text-xs ${result.applied ? 'border-success/30 bg-success/5 text-success' : 'border-danger/30 bg-danger/5 text-danger'}`}>
          {result.applied ? '已应用' : ''}
          {result.persisted ? ' · 已落盘' : result.persist_error ? ` · 落盘失败: ${result.persist_error}` : ''}
          {result.reloaded ? ` · 已从 ${result.path} 重载` : ''}
        </div>
      )}

      {/* 配置段 */}
      <div className="grid grid-cols-2 gap-4">
        {sections.map(([sectionName, data]) => {
          const meta = SECTION_META[sectionName] || { title: sectionName, desc: '' }
          if (!isNested(data)) return null

          return (
            <div key={sectionName} className="rounded-xl border border-border bg-bg-card">
              <div className="border-b border-border px-4 py-2.5">
                <h2 className="text-sm font-medium text-text-primary">{meta.title}</h2>
                <p className="text-[11px] text-text-muted">{meta.desc}</p>
              </div>
              <div className="p-3 space-y-1.5">
                {Object.entries(data).map(([key, val]) => {
                  // 跳过嵌套对象（如 embed 的 provider 子对象）
                  if (isNested(val as FieldValue)) {
                    return <NestedSection key={key} section={sectionName} parent={key} data={val as Record<string, FieldValue>} onChange={updateNested} sources={sources} />
                  }
                  return <FieldRow key={key} section={sectionName} field={key} value={val as FieldValue} onChange={updateField} source={sources[`${sectionName}.${key}`]} />
                })}
              </div>
            </div>
          )
        })}
      </div>

      {/* 原始 JSON */}
      <details className="rounded-xl border border-border bg-bg-card">
        <summary className="cursor-pointer px-4 py-2 text-xs text-text-muted">原始 JSON</summary>
        <pre className="max-h-80 overflow-auto border-t border-border p-4 font-mono text-xs text-text-secondary">{JSON.stringify(config, null, 2)}</pre>
      </details>

      {/* ── 快照导出/导入（plan26 5.1） ── */}
      <section className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <Camera className="h-4 w-4 text-accent" /> 配置快照
          <span className="text-[10px] font-normal text-text-muted">锚定运行时状态（含热切换值）</span>
        </h2>
        <div className="flex flex-wrap items-center gap-2">
          <button onClick={exportSnapshot} disabled={snapBusy === 'export'}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40">
            {snapBusy === 'export' ? <Loader2 className="h-3 w-3 animate-spin" /> : <Download className="h-3 w-3" />} 导出快照
          </button>
          <label className={`flex cursor-pointer items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover ${snapBusy ? 'pointer-events-none opacity-40' : ''}`}>
            {snapBusy === 'preview' ? <Loader2 className="h-3 w-3 animate-spin" /> : <Upload className="h-3 w-3" />} 导入（预览）
            <input type="file" accept="application/json" className="hidden"
              onChange={(e) => { const f = e.target.files?.[0]; if (f) importSnapshotFile(f, false); e.currentTarget.value = '' }} />
          </label>
          {importPreview && importPreview.changed_fields > 0 && (
            <label className={`flex cursor-pointer items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:opacity-90 ${snapBusy ? 'pointer-events-none opacity-40' : ''}`}>
              {snapBusy === 'apply' ? <Loader2 className="h-3 w-3 animate-spin" /> : <Upload className="h-3 w-3" />}
              确认导入（{importPreview.changed_fields} 项变更）
              <input type="file" accept="application/json" className="hidden"
                onChange={(e) => { const f = e.target.files?.[0]; if (f) importSnapshotFile(f, true); e.currentTarget.value = '' }} />
            </label>
          )}
        </div>
        {snapMsg && <p className="text-xs text-info">{snapMsg}</p>}
        {importPreview && (
          <div className="space-y-1.5 rounded-lg bg-bg-panel p-3">
            <p className="text-xs text-text-secondary">
              预览：{importPreview.changed_fields} 个字段将变更
              {importPreview.changed_fields === 0 && '（快照与当前配置一致）'}
            </p>
            {importPreview.changed_fields > 0 && (
              <div className="max-h-48 overflow-auto">
                <table className="w-full text-xs">
                  <thead>
                    <tr className="border-b border-border text-left text-[10px] uppercase text-text-muted">
                      <th className="py-1 pr-3">字段</th>
                      <th className="py-1 pr-3">当前值</th>
                      <th className="py-1 pr-3">快照值</th>
                    </tr>
                  </thead>
                  <tbody>
                    {importPreview.diff.map((d: any) => (
                      <tr key={d.field} className="border-b border-border/50">
                        <td className="py-1 pr-3 font-mono">{d.field}</td>
                        <td className="py-1 pr-3 font-mono text-text-muted">{JSON.stringify(d.current)}</td>
                        <td className="py-1 pr-3 font-mono text-accent">{JSON.stringify(d.snapshot)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            <p className="text-[10px] text-text-muted">确认导入需重新选择同一快照文件（防误操作）；导入走 PUT /api/config 同链路（分类管控/审计继承），持久化需另点顶部"落盘+保存"。</p>
          </div>
        )}
      </section>

      {/* ── 三层漂移（plan26 5.3） ── */}
      <section className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <GitCompare className="h-4 w-4 text-accent" /> 配置漂移对比
          <span className="text-[10px] font-normal text-text-muted">pks.toml vs toml+env vs 运行时</span>
        </h2>
        <button onClick={loadDrift} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
          <GitCompare className="h-3 w-3" /> 重新对比
        </button>
        {driftError && <p className="text-xs text-danger">{driftError}</p>}
        {drift && !drift.comparable && <p className="text-xs text-text-muted">{drift.message}</p>}
        {drift?.comparable && (
          <>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1.5 rounded-lg bg-bg-panel p-3">
                <p className="text-xs font-medium text-text-secondary">env 覆盖层（{drift.env_overrides.length} 项）</p>
                {drift.env_overrides.length === 0 ? (
                  <p className="text-[11px] text-text-muted">无环境变量覆盖</p>
                ) : (
                  drift.env_overrides.map((d: any) => (
                    <p key={d.field} className="font-mono text-[11px]">
                      <span className="text-text-muted">{d.field}：</span>
                      <span className="text-text-secondary">{JSON.stringify(d.current)}</span>
                      <span className="text-accent"> → {JSON.stringify(d.snapshot)}</span>
                    </p>
                  ))
                )}
              </div>
              <div className="space-y-1.5 rounded-lg bg-bg-panel p-3">
                <p className="text-xs font-medium text-text-secondary">运行时漂移（{drift.runtime_drift.length} 项）</p>
                {drift.runtime_drift.length === 0 ? (
                  <p className="text-[11px] text-text-muted">运行时与磁盘一致（重启无变化）</p>
                ) : (
                  <>
                    {drift.runtime_drift.slice(0, 8).map((d: any) => (
                      <p key={d.field} className="font-mono text-[11px]">
                        <span className="text-text-muted">{d.field}：</span>
                        <span className="text-text-secondary">{JSON.stringify(d.current)}</span>
                        <span className="text-warning"> → {JSON.stringify(d.snapshot)}</span>
                      </p>
                    ))}
                    {drift.runtime_drift.length > 8 && (
                      <p className="text-[11px] text-text-muted">… 共 {drift.runtime_drift.length} 项（右向 = 重启后得到的磁盘值；未落盘的热切换会回退）</p>
                    )}
                  </>
                )}
              </div>
            </div>
            <p className="text-[10px] text-text-muted">左：环境变量在 pks.toml 之上覆盖的字段。右：运行时 vs 磁盘（toml+env）——热切换未落盘的字段在此现形，重启即回退。</p>
          </>
        )}
      </section>

      {/* ── 变更历史（plan26 5.2，审计线 config_change 记录） ── */}
      <section className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <History className="h-4 w-4 text-accent" /> 配置变更历史
          <span className="text-[10px] font-normal text-text-muted">审计线（最近 50 条）</span>
        </h2>
        <button onClick={loadChanges} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
          <History className="h-3 w-3" /> 加载历史
        </button>
        {changesError && (
          <p className="text-xs text-text-muted">无法加载（{changesError}）。</p>
        )}
        {changes.length === 0 && !changesError && (
          <p className="text-[11px] text-text-muted">尚无记录（或未加载）。</p>
        )}
        {changes.length > 0 && (
          <div className="max-h-60 overflow-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-left text-[10px] uppercase text-text-muted">
                  <th className="py-1 pr-3">时间</th>
                  <th className="py-1 pr-3">操作者</th>
                  <th className="py-1 pr-3">结果</th>
                  <th className="py-1 pr-3">变更</th>
                </tr>
              </thead>
              <tbody>
                {changes.map((e: any, i: number) => (
                  <tr key={i} className="border-b border-border/50 align-top">
                    <td className="py-1 pr-3 whitespace-nowrap text-text-muted">{new Date(e.timestamp * 1000).toLocaleString()}</td>
                    <td className="py-1 pr-3 font-mono">{e.agent_id}</td>
                    <td className={`py-1 pr-3 ${e.result === 'success' ? 'text-success' : 'text-warning'}`}>{e.result}</td>
                    <td className="py-1 pr-3">
                      {(e.filters?.changes || []).map((c: any, j: number) => (
                        <p key={j} className="font-mono text-[10px]">
                          <span className="text-text-muted">{c.field}：</span>
                          <span className="text-text-secondary">{JSON.stringify(c.old_value)}</span>
                          <span className="text-accent"> → {JSON.stringify(c.new_value)}</span>
                        </p>
                      ))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  )
}

/* ─── 子组件 ─── */

function FieldRow({ section, field, value, onChange, source }: {
  section: string
  field: string
  value: FieldValue
  onChange: (section: string, field: string, value: FieldValue) => void
  source?: FieldSource
}) {
  const isBool = typeof value === 'boolean'
  const isNum = typeof value === 'number'
  const isNull = value === null

  // rls_mode 三档枚举（plan31 3.1）：热调即生效（AtomicU8），配下拉 + 档位说明，
  // 替代裸文本框——档位语义（off/owner/strict）见 owner_stamp.rs 三档注释。
  const isRlsMode = section === 'security' && field === 'rls_mode'
  const RLS_OPTIONS: { value: string; label: string; desc: string }[] = [
    { value: 'off', label: 'off', desc: '关闭过滤（数据仍盖章归属列）' },
    { value: 'owner', label: 'owner', desc: '有归属列的表按 owner 过滤，存量表放行' },
    { value: 'strict', label: 'strict', desc: '无归属列的表对非管理员不可见' },
  ]
  if (isRlsMode) {
    const cur = RLS_OPTIONS.find((o) => o.value === value)
    return (
      <div className="flex items-center justify-between gap-2 py-0.5">
        <span className="flex shrink-0 items-center gap-1 text-xs text-text-muted">
          rls_mode（行级安全档位）
          {source && <SourceBadge source={source} />}
        </span>
        <div className="flex items-center gap-2">
          <select value={String(value)} onChange={(e) => onChange(section, field, e.target.value)}
            className="rounded border border-border bg-bg-panel px-2 py-0.5 text-xs font-mono text-text-primary focus:border-accent focus:outline-none">
            {RLS_OPTIONS.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
          </select>
          <span className="max-w-52 truncate text-[10px] text-text-muted" title={cur?.desc}>{cur?.desc}</span>
        </div>
      </div>
    )
  }

  if (isNull) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className="text-xs text-text-muted">{field}</span>
        <span className="text-xs text-text-muted italic">null</span>
      </div>
    )
  }

  if (isBool) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className="flex items-center gap-1 text-xs text-text-muted">
          {field}
          {source && <SourceBadge source={source} />}
        </span>
        <button onClick={() => onChange(section, field, !value)}
          className={`rounded px-2 py-0.5 text-xs transition-colors ${value ? 'bg-success/20 text-success' : 'bg-bg-hover text-text-muted'}`}>
          {value ? 'ON' : 'OFF'}
        </button>
      </div>
    )
  }

  return (
    <div className="flex items-center justify-between py-0.5 gap-2">
      <span className="flex shrink-0 items-center gap-1 text-xs text-text-muted">
        {field}
        {source && <SourceBadge source={source} />}
      </span>
      <input
        type={isNum ? 'number' : 'text'}
        step={isNum ? 'any' : undefined}
        value={String(value)}
        onChange={(e) => {
          const v = isNum ? Number(e.target.value) : e.target.value
          onChange(section, field, isNum && isNaN(v as number) ? value : v)
        }}
        className="w-32 rounded border border-border bg-bg-panel px-2 py-0.5 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
      />
    </div>
  )
}

function NestedSection({ section, parent, data, onChange, sources }: {
  section: string
  parent: string
  data: Record<string, FieldValue>
  onChange: (section: string, parent: string, field: string, value: FieldValue) => void
  sources: Record<string, FieldSource>
}) {
  // 如果子对象全是 null（如 embed 的 provider 子对象），用紧凑列表
  const allNull = Object.values(data).every((v) => v === null)
  if (allNull) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className="text-xs text-text-muted">{parent}</span>
        <span className="text-xs text-text-muted italic">未配置</span>
      </div>
    )
  }

  const entries = Object.entries(data).filter(([, v]) => !isNested(v))

  return (
    <details className="rounded-lg border border-border/50">
      <summary className="cursor-pointer px-3 py-1.5 text-xs font-medium text-text-primary">{parent}</summary>
      <div className="border-t border-border px-3 py-1.5 space-y-0.5">
        {entries.map(([key, val]) => (
          <NestedField key={key} section={section} parent={parent} field={key} value={val} onChange={onChange} source={sources[`${section}.${parent}.${key}`]} />
        ))}
      </div>
    </details>
  )
}

function NestedField({ section, parent, field, value, onChange, source }: {
  section: string
  parent: string
  field: string
  value: FieldValue
  onChange: (section: string, parent: string, field: string, value: FieldValue) => void
  source?: FieldSource
}) {
  const isBool = typeof value === 'boolean'
  const isNum = typeof value === 'number'
  const isNull = value === null

  if (isNull) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className="flex items-center gap-1 text-[11px] text-text-muted">
          {field}
          {source && <SourceBadge source={source} />}
        </span>
        <span className="text-[11px] text-text-muted italic">null</span>
      </div>
    )
  }

  if (isBool) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className="flex items-center gap-1 text-[11px] text-text-muted">
          {field}
          {source && <SourceBadge source={source} />}
        </span>
        <button onClick={() => onChange(section, parent, field, !value)}
          className={`rounded px-2 py-0.5 text-[11px] ${value ? 'bg-success/20 text-success' : 'bg-bg-hover text-text-muted'}`}>
          {value ? 'ON' : 'OFF'}
        </button>
      </div>
    )
  }

  return (
    <div className="flex items-center justify-between py-0.5 gap-2">
      <span className="flex shrink-0 items-center gap-1 text-[11px] text-text-muted">
        {field}
        {source && <SourceBadge source={source} />}
      </span>
      <input
        type={isNum ? 'number' : 'text'}
        step={isNum ? 'any' : undefined}
        value={String(value)}
        onChange={(e) => {
          const v = isNum ? Number(e.target.value) : e.target.value
          onChange(section, parent, field, isNum && isNaN(v as number) ? value : v)
        }}
        className="w-24 rounded border border-border bg-bg-panel px-2 py-0.5 text-right text-[11px] font-mono text-text-primary focus:border-accent focus:outline-none"
      />
    </div>
  )
}