import { useState, useEffect } from 'react'
import { useQuery } from '@tanstack/react-query'
import {
  Sparkles, Play, Loader2, Settings2, CheckCircle, Zap, Key, Globe, Cpu, Cloud, Save, RefreshCw,
  ChevronDown, ChevronRight, Database, LifeBuoy,
} from 'lucide-react'
import { db, api } from '../lib/api'

/* ─── 15 个预设服务商完整清单（来自 presets.rs） ─── */
const PROVIDERS = [
  // 本地
  { value: 'passthrough', label: 'Passthrough', group: '本地', icon: Cpu, dim: 0, model: '-', endpoint: '-', desc: '透传，零开销' },
  { value: 'dummy', label: 'Dummy (哈希)', group: '本地', icon: Cpu, dim: 256, model: 'FNV-1a', endpoint: '-', desc: '纯本地哈希嵌入' },
  { value: 'ollama', label: 'Ollama', group: '本地', icon: Cpu, dim: 768, model: 'nomic-embed-text', endpoint: 'http://localhost:11434/api/embeddings', desc: '本地推理' },
  { value: 'localai', label: 'LocalAI', group: '本地', icon: Cpu, dim: 1536, model: 'text-embedding-ada-002', endpoint: 'http://localhost:8080/v1/embeddings', desc: '本地推理' },
  // 国内
  { value: 'zhipu', label: '智谱 GLM', group: '国内', icon: Cloud, dim: 2048, model: 'embedding-3', endpoint: 'https://open.bigmodel.cn/api/paas/v4/embeddings', desc: '2048 维' },
  { value: 'tongyi', label: '通义千问', group: '国内', icon: Cloud, dim: 1024, model: 'text-embedding-v3', endpoint: 'DashScope', desc: '阿里云' },
  { value: 'qwen', label: 'Qwen', group: '国内', icon: Cloud, dim: 1024, model: 'text-embedding-v3', endpoint: 'DashScope', desc: '千问' },
  { value: 'volcengine', label: '火山引擎', group: '国内', icon: Cloud, dim: 2048, model: 'doubao-embedding', endpoint: 'https://ark.cn-beijing.volces.com/api/v3/embeddings', desc: '字节豆包' },
  { value: 'moonshot', label: '月之暗面', group: '国内', icon: Cloud, dim: 1024, model: 'moonshot-v1-8k-embedding', endpoint: 'https://api.moonshot.cn/v1/embeddings', desc: 'Kimi' },
  { value: 'baidu', label: '百度文心', group: '国内', icon: Cloud, dim: 1024, model: 'bge-large-zh', endpoint: '百度千帆', desc: '需 Secret Key' },
  { value: 'hunyuan', label: '腾讯混元', group: '国内', icon: Cloud, dim: 1024, model: 'hunyuan-embedding', endpoint: '腾讯云', desc: '腾讯' },
  { value: 'siliconflow', label: '硅基流动', group: '国内', icon: Cloud, dim: 1024, model: 'BAAI/bge-large-zh-v1.5', endpoint: 'https://api.siliconflow.cn/v1/embeddings', desc: '开源模型' },
  // 海外
  { value: 'openai', label: 'OpenAI', group: '海外', icon: Globe, dim: 1536, model: 'text-embedding-3-small', endpoint: 'https://api.openai.com/v1/embeddings', desc: '1536 维' },
  { value: 'cohere', label: 'Cohere', group: '海外', icon: Globe, dim: 1024, model: 'embed-multilingual-v3.0', endpoint: 'https://api.cohere.ai/v1/embed', desc: '多语言' },
] as const

const GROUPS = ['本地', '国内', '海外']

export default function EmbedPlayground() {
  // 动作类错误（配置/测试）本地态——与 query 加载错误分离
  const [actionErr, setActionErr] = useState('')



  // 配置
  const [provider, setProvider] = useState('dummy')
  const [dimension, setDimension] = useState(256)
  const [apiKey, setApiKey] = useState('')
  const [endpoint, setEndpoint] = useState('')

  // 测试
  const [testText, setTestText] = useState('PKS-DB 是 AI 原生数据库')
  const [embedResult, setEmbedResult] = useState<any>(null)

  const [busy, setBusy] = useState('')


  // 缓存/降级折叠配置区（plan26 4.2）：读 GET /api/config 的 embed 段，
  // 保存走 PUT /api/config + persist——后端把 embed 段归 C 类 unwired
  // （cache 容量构建期烘进 provider），落盘后重启才生效。
  const [advOpen, setAdvOpen] = useState(false)
  const [advLoaded, setAdvLoaded] = useState(false)
  const [persistEmbed, setPersistEmbed] = useState(true)
  const [cacheCfg, setCacheCfg] = useState({ enabled: true, capacity: 10000, ttl_secs: 3600 })
  const [fallbackCfg, setFallbackCfg] = useState({ enabled: true, strategy: 'bm25', warn_user: true })
  const [advMsg, setAdvMsg] = useState('')
  const [fullConfig, setFullConfig] = useState<any>(null)

  async function loadEmbedAdv() {
    setBusy('adv-load')
    setAdvMsg('')
    try {
      const resp = await api.getConfig()
      const embed = resp.data.config?.embed || {}
      setFullConfig(resp.data.config)
      if (embed.cache) setCacheCfg(embed.cache)
      if (embed.fallback) setFallbackCfg(embed.fallback)
      setAdvLoaded(true)
    } catch (e: any) { setAdvMsg(`读取失败：${e.message}`) }
    finally { setBusy('') }
  }

  async function saveEmbedAdv() {
    if (!fullConfig) return
    setBusy('adv-save')
    setAdvMsg('')
    try {
      const next = { ...fullConfig, embed: { ...fullConfig.embed, cache: cacheCfg, fallback: fallbackCfg } }
      const resp = await api.putConfig(next, persistEmbed)
      const d = resp.data
      const unwired: string[] = d.unwired_sections || []
      const hit = unwired.some((s) => s.startsWith('embed'))
      setAdvMsg(
        hit || !d.applied
          ? `已保存${d.persisted ? '并落盘' : ''}——embed 段为 C 类配置，重启后生效`
          : `已保存${d.persisted ? '并落盘' : ''}`,
      )
    } catch (e: any) { setAdvMsg(`保存失败：${e.message}`) }
    finally { setBusy('') }
  }

  function toggleAdv() {
    const next = !advOpen
    setAdvOpen(next)
    if (next && !advLoaded && !busy) loadEmbedAdv()
  }

  const selectedProvider = PROVIDERS.find((p) => p.value === provider)!
  const isRemote = selectedProvider.group !== '本地' || provider === 'ollama' || provider === 'localai'

  // ── 服务端状态 useQuery 化（plan31 3.3）：auto_embed 状态开机自拉 + 缓存回放 ──
  const statusQuery = useQuery({
    queryKey: ['embed-status'],
    queryFn: () => db.actuate('auto_embed_status'),
  })
  const loading = statusQuery.isPending
  const error = statusQuery.error?.message || ''
  const status = statusQuery.data ?? null

  useEffect(() => {
    const resp = statusQuery.data
    if (resp) {
      if (resp?.provider) setProvider(resp.provider)
      if (resp?.dimension) setDimension(resp.dimension)
    }
  }, [statusQuery.data])

  function loadStatus() {
    statusQuery.refetch()
  }

  function selectProvider(p: string) {
    const preset = PROVIDERS.find((x) => x.value === p)!
    setProvider(p)
    setDimension(preset.dim)
    setEndpoint(preset.endpoint !== '-' ? preset.endpoint : '')
  }

  async function applyConfig() {
    setBusy('config')
    setActionErr('')
    try {
      await db.actuate('auto_embed_config', {
        provider,
        dimension,
        api_key: apiKey || undefined,
        endpoint: endpoint || undefined,
      })
      await loadStatus()
    } catch (e: any) { setActionErr(e.message) }
    finally { setBusy('') }
  }

  async function testEmbed() {
    setBusy('embed')
    setActionErr('')
    setEmbedResult(null)
    try {
      const resp = await db.actuate('auto_embed', { text: testText })
      setEmbedResult(resp)
    } catch (e: any) { setActionErr(e.message) }
    finally { setBusy('') }
  }

  if (loading) return <div className="flex h-full items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Sparkles className="h-5 w-5 text-accent" /> Embedding 配置中心
        </h1>
        <button onClick={loadStatus} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
          <RefreshCw className="h-3 w-3" /> 刷新状态
        </button>
      </div>

      {/* 当前状态 */}
      {status && (
        <div className="grid grid-cols-4 gap-3">
          <StatCard label="当前 Provider" value={status.provider || '未配置'} />
          <StatCard label="维度" value={String(status.dimension || '-')} />
          <StatCard label="已启用" value={status.enabled ? '是' : '否'} ok={status.enabled} />
          <StatCard label="类型" value={selectedProvider.group} />
        </div>
      )}

      <div className="grid grid-cols-5 gap-4">
        {/* ═══ 左侧：服务商选择 ═══ */}
        <div className="col-span-3 space-y-3">
          <div className="rounded-xl border border-border bg-bg-card p-4">
            <h2 className="mb-3 flex items-center gap-2 text-sm font-medium text-text-primary">
              <Cloud className="h-4 w-4 text-accent" /> 选择服务商
            </h2>
            <div className="space-y-3">
              {GROUPS.map((group) => (
                <div key={group}>
                  <div className="mb-1.5 text-[11px] font-medium uppercase tracking-wider text-text-muted">{group}</div>
                  <div className="grid grid-cols-3 gap-2">
                    {PROVIDERS.filter((p) => p.group === group).map((p) => (
                      <button key={p.value} onClick={() => selectProvider(p.value)}
                        className={`rounded-lg border p-2.5 text-left transition-all ${provider === p.value
                            ? 'border-accent bg-accent-dim ring-1 ring-accent/30'
                            : 'border-border bg-bg-panel hover:border-accent/40'
                          }`}>
                        <div className="flex items-center justify-between">
                          <span className={`text-xs font-medium ${provider === p.value ? 'text-accent' : 'text-text-primary'}`}>{p.label}</span>
                          {provider === p.value && <CheckCircle className="h-3 w-3 text-accent" />}
                        </div>
                        <div className="mt-0.5 text-[10px] text-text-muted">{p.dim > 0 ? `${p.dim} 维` : p.desc}</div>
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>

        {/* ═══ 右侧：配置 + 测试 ═══ */}
        <div className="col-span-2 space-y-3">
          {/* 参数配置 */}
          <div className="space-y-3 rounded-xl border border-border bg-bg-card p-4">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <Settings2 className="h-4 w-4 text-accent" /> {selectedProvider.label} 配置
            </h2>

            {/* 预设信息 */}
            <div className="space-y-1 rounded-lg bg-bg-panel p-2.5 text-xs">
              <Row label="模型" value={selectedProvider.model} />
              <Row label="默认维度" value={selectedProvider.dim > 0 ? String(selectedProvider.dim) : '-'} />
              <Row label="端点" value={selectedProvider.endpoint} />
            </div>

            {/* 维度覆盖 */}
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">向量维度</label>
              <input type="number" value={dimension} onChange={(e) => setDimension(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>

            {/* API Key（远程服务需要） */}
            {isRemote && (
              <div className="space-y-1">
                <label className="flex items-center gap-1 text-xs text-text-secondary">
                  <Key className="h-3 w-3" /> API Key
                </label>
                <input type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder="sk-..."
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
              </div>
            )}

            {/* 自定义端点 */}
            {isRemote && (
              <div className="space-y-1">
                <label className="flex items-center gap-1 text-xs text-text-secondary">
                  <Globe className="h-3 w-3" /> 端点（可选覆盖）
                </label>
                <input value={endpoint} onChange={(e) => setEndpoint(e.target.value)} placeholder={selectedProvider.endpoint}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-xs focus:border-accent focus:outline-none" />
              </div>
            )}

            <button onClick={applyConfig} disabled={busy === 'config'}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {busy === 'config' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
              应用配置
            </button>
          </div>

          {/* 向量测试 */}
          <div className="space-y-3 rounded-xl border border-border bg-bg-card p-4">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <Zap className="h-4 w-4 text-accent" /> 向量生成测试
            </h2>
            <textarea value={testText} onChange={(e) => setTestText(e.target.value)} rows={2}
              className="w-full rounded-lg border border-border bg-bg-panel p-2.5 text-sm focus:border-accent focus:outline-none" />
            <button onClick={testEmbed} disabled={busy === 'embed' || !testText}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-bg-panel border border-border px-4 py-2 text-xs text-text-primary hover:bg-bg-hover disabled:opacity-40">
              {busy === 'embed' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
              生成向量
            </button>

            {embedResult?.vector && (
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 text-xs text-success">
                  <CheckCircle className="h-3.5 w-3.5" /> {embedResult.vector.length} 维向量
                </div>
                <div className="flex flex-wrap gap-1">
                  {embedResult.vector.slice(0, 16).map((v: number, i: number) => (
                    <span key={i} className="rounded bg-bg-panel px-1.5 py-0.5 font-mono text-[10px] text-text-secondary">
                      {v.toFixed(3)}
                    </span>
                  ))}
                  {embedResult.vector.length > 16 && <span className="text-[10px] text-text-muted">... +{embedResult.vector.length - 16}</span>}
                </div>
              </div>
            )}
          </div>
        </div>
      </div>

      {/* 缓存/降级配置（plan26 4.2：内联折叠区；C 类——cache 容量构建期烘进 provider，落盘后重启生效） */}
      <div className="rounded-xl border border-border bg-bg-card">
        <button onClick={toggleAdv} className="flex w-full items-center justify-between p-3 text-left hover:bg-bg-hover/50">
          <span className="flex items-center gap-2 text-sm font-medium text-text-primary">
            {advOpen ? <ChevronDown className="h-4 w-4 text-text-muted" /> : <ChevronRight className="h-4 w-4 text-text-muted" />}
            <Database className="h-4 w-4 text-accent" /> 缓存与降级配置
          </span>
          <span className="rounded bg-warning/10 px-1.5 py-0.5 text-[10px] text-warning">C 类 · 落盘后重启生效</span>
        </button>
        {advOpen && (
          <div className="space-y-4 border-t border-border p-4">
            {busy === 'adv-load' && <p className="flex items-center gap-2 text-xs text-text-muted"><Loader2 className="h-3 w-3 animate-spin" /> 读取当前配置…</p>}
            {/* 缓存 */}
            <div className="space-y-2">
              <label className="flex items-center justify-between text-xs text-text-secondary">
                <span className="flex items-center gap-1"><Database className="h-3 w-3" /> Embedding 缓存（cache）</span>
                <span className="flex items-center gap-1.5">
                  启用 <input type="checkbox" checked={cacheCfg.enabled} onChange={(e) => setCacheCfg({ ...cacheCfg, enabled: e.target.checked })} className="accent-accent" />
                </span>
              </label>
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <label className="text-xs text-text-muted">容量（条）</label>
                  <input type="number" min={1} value={cacheCfg.capacity} onChange={(e) => setCacheCfg({ ...cacheCfg, capacity: Number(e.target.value) })}
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                </div>
                <div className="space-y-1">
                  <label className="text-xs text-text-muted">TTL（秒）</label>
                  <input type="number" min={0} value={cacheCfg.ttl_secs} onChange={(e) => setCacheCfg({ ...cacheCfg, ttl_secs: Number(e.target.value) })}
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                </div>
              </div>
            </div>
            {/* 降级 */}
            <div className="space-y-2">
              <label className="flex items-center justify-between text-xs text-text-secondary">
                <span className="flex items-center gap-1"><LifeBuoy className="h-3 w-3" /> 降级策略（fallback）</span>
                <span className="flex items-center gap-1.5">
                  启用 <input type="checkbox" checked={fallbackCfg.enabled} onChange={(e) => setFallbackCfg({ ...fallbackCfg, enabled: e.target.checked })} className="accent-accent" />
                </span>
              </label>
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <label className="text-xs text-text-muted">策略（默认 bm25）</label>
                  <input value={fallbackCfg.strategy} onChange={(e) => setFallbackCfg({ ...fallbackCfg, strategy: e.target.value })} placeholder="bm25"
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                </div>
                <div className="flex items-end space-y-1">
                  <label className="flex items-center gap-1.5 pb-2 text-xs text-text-muted">
                    <input type="checkbox" checked={fallbackCfg.warn_user} onChange={(e) => setFallbackCfg({ ...fallbackCfg, warn_user: e.target.checked })} className="accent-accent" />
                    降级时警告用户
                  </label>
                </div>
              </div>
            </div>
            {/* 保存 */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3">
              <label className="flex items-center gap-1.5 text-xs text-text-secondary">
                <input type="checkbox" checked={persistEmbed} onChange={(e) => setPersistEmbed(e.target.checked)} className="accent-accent" />
                同时落盘（pks.toml）
              </label>
              <button onClick={saveEmbedAdv} disabled={busy === 'adv-save' || !advLoaded}
                className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50">
                {busy === 'adv-save' ? <Loader2 className="h-3 w-3 animate-spin" /> : <Save className="h-3 w-3" />} 保存
              </button>
            </div>
            {advMsg && <p className="text-xs text-info">{advMsg}</p>}
            <p className="text-[11px] leading-relaxed text-text-muted">
              缓存容量在引擎构建时固化进 embedding provider（构建期消费），运行时修改不会热生效——
              保存并落盘后需重启服务才应用。降级策略同此。
            </p>
          </div>
        )}
      </div>

      {error && <p className="text-sm text-danger">{error || actionErr}</p>}
    </div>
  )
}

function StatCard({ label, value, ok }: { label: string; value: string; ok?: boolean }) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-3">
      <div className="flex items-center justify-between">
        <span className="text-xs text-text-muted">{label}</span>
        {ok !== undefined && (ok ? <CheckCircle className="h-4 w-4 text-success" /> : <span className="h-3 w-3 rounded-full bg-text-muted/20" />)}
      </div>
      <p className={`mt-1 truncate text-sm font-medium ${ok === false ? 'text-text-muted' : 'text-text-primary'}`}>{value}</p>
    </div>
  )
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <span className="shrink-0 text-text-muted">{label}</span>
      <span className="truncate font-mono text-text-secondary" title={value}>{value}</span>
    </div>
  )
}