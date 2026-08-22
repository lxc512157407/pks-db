import { useState, useEffect, useCallback } from 'react'
import { Settings, Save, RefreshCw, Loader2, CheckCircle, FileText, AlertTriangle } from 'lucide-react'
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
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [persist, setPersist] = useState(true)
  const [error, setError] = useState('')
  const [result, setResult] = useState<any>(null)

  // 来源层（plan26 3.2）：失败静默降级——徽标是增强信息，不阻塞配置管理
  const [sources, setSources] = useState<Record<string, FieldSource>>({})
  const [runtimeOverrides, setRuntimeOverrides] = useState<string[]>([])

  const load = useCallback(async () => {
    setLoading(true)
    try {
      api.getEffectiveConfig()
        .then((r) => {
          const map: Record<string, FieldSource> = {}
          for (const [path, info] of Object.entries(r.data.fields || {})) {
            map[path] = (info as any)?.source ?? 'unknown'
          }
          setSources(map)
          setRuntimeOverrides(
            (r.data.runtime_overrides || []).map((o: any) => o.field as string),
          )
        })
        .catch(() => {})
      const resp = await api.getConfig()
      setConfig(resp.data.config)
      setFileInfo(resp.data.file)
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

  async function reload() {
    try {
      const resp = await api.reloadConfig()
      setResult(resp.data)
      load()
    } catch (e: any) {
      setError(e.message)
    }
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
  if (error && Object.keys(config).length === 0) return <div className="flex h-full items-center justify-center text-danger">{error}</div>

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

      {error && <p className="text-sm text-danger">{error}</p>}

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