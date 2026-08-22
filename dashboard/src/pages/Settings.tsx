import { useEffect, useState } from 'react'
import { KeyRound, Check, Bot, Zap, Puzzle, Gauge } from 'lucide-react'
import { setApiKey, checkApiKey, api, HooksView, LimitsView } from '../lib/api'
import { getLlmConfig, setLlmConfig, clearLlmConfig, LLM_PRESETS } from '../lib/llm'

export default function Settings() {
  // ── DB API Key ──
  const [apiKey, setApiKeyVal] = useState(localStorage.getItem('pks_api_key') || '')
  const [dbSaved, setDbSaved] = useState(false)

  function saveDbKey() {
    setApiKey(apiKey)
    setDbSaved(true)
    setTimeout(() => setDbSaved(false), 3000)
  }

  // ── Hooks 挂载视图（plan26 3.8） ──
  const [hooks, setHooks] = useState<HooksView | null>(null)
  const [hooksError, setHooksError] = useState('')

  useEffect(() => {
    api.getHooks()
      .then((r) => setHooks(r.data))
      .catch((e) => setHooksError(e.message))
  }, [])

  // ── 速率限制（plan26 3.4：window/max_requests A 类热调） ──
  const [limits, setLimits] = useState<LimitsView | null>(null)
  const [limitsError, setLimitsError] = useState('')
  const [limitsSaved, setLimitsSaved] = useState(false)
  const [limitWindow, setLimitWindow] = useState('')
  const [limitMaxReq, setLimitMaxReq] = useState('')

  function loadLimits() {
    api.getLimits()
      .then((r) => {
        setLimits(r.data)
        setLimitWindow(r.data.window_secs != null ? String(r.data.window_secs) : '')
        setLimitMaxReq(r.data.max_requests != null ? String(r.data.max_requests) : '')
      })
      .catch((e) => setLimitsError(e.message))
  }

  useEffect(() => { loadLimits() }, [])

  async function saveLimits() {
    setLimitsError('')
    const body: { window_secs?: number; max_requests?: number } = {}
    if (limitWindow !== '') body.window_secs = Number(limitWindow)
    if (limitMaxReq !== '') body.max_requests = Number(limitMaxReq)
    try {
      await api.putLimits(body)
      setLimitsSaved(true)
      setTimeout(() => setLimitsSaved(false), 3000)
      loadLimits()
    } catch (e: any) {
      setLimitsError(e.message)
    }
  }

  // ── LLM Config ──
  const existing = getLlmConfig()
  const [llmEndpoint, setLlmEndpoint] = useState(existing?.endpoint || '')
  const [llmKey, setLlmKey] = useState(existing?.apiKey || '')
  const [llmModel, setLlmModel] = useState(existing?.model || '')
  const [llmSaved, setLlmSaved] = useState(false)
  const [testing, setTesting] = useState(false)
  const [testResult, setTestResult] = useState('')

  function saveLlm() {
    if (!llmEndpoint || !llmModel) return
    setLlmConfig({ endpoint: llmEndpoint, apiKey: llmKey, model: llmModel })
    setLlmSaved(true)
    setTimeout(() => setLlmSaved(false), 3000)
  }

  function clearLlm() {
    clearLlmConfig()
    setLlmEndpoint('')
    setLlmKey('')
    setLlmModel('')
  }

  function applyPreset(preset: typeof LLM_PRESETS[number]) {
    setLlmEndpoint(preset.endpoint)
    setLlmModel(preset.model)
  }

  async function testLlm() {
    setTesting(true)
    setTestResult('')
    try {
      const url = `${llmEndpoint.replace(/\/$/, '')}/chat/completions`
      const resp = await fetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${llmKey}` },
        body: JSON.stringify({
          model: llmModel,
          messages: [{ role: 'user', content: 'Hi, reply "ok"' }],
          max_tokens: 5,
        }),
      })
      if (resp.ok) {
        const data = await resp.json()
        const reply = data.choices?.[0]?.message?.content || ''
        setTestResult(`连接成功！模型回复: "${reply}"`)
      } else {
        setTestResult(`失败: HTTP ${resp.status}`)
      }
    } catch (e: any) {
      setTestResult(`错误: ${e.message}`)
    } finally {
      setTesting(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-6 max-w-2xl">
      <h1 className="text-xl font-semibold text-text-primary">连接设置</h1>

      {/* ── 数据库 API Key ── */}
      <section className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <KeyRound className="h-4 w-4 text-accent" /> 数据库 API Key
        </h2>
        <input type="password" value={apiKey} onChange={(e) => setApiKeyVal(e.target.value)}
          placeholder="PKS_SERVER_API_KEY 的值..."
          className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
        <p className="text-xs text-text-muted">
          设置环境变量 <code className="rounded bg-bg-hover px-1">PKS_SERVER_API_KEY</code> 的值。留空则不发送 Authorization 头。
        </p>
        <div className="flex items-center gap-3">
          <button onClick={saveDbKey}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover">
            {dbSaved ? <Check className="h-3.5 w-3.5" /> : <KeyRound className="h-3.5 w-3.5" />}
            {dbSaved ? '已保存' : '保存'}
          </button>
          {checkApiKey() && (
            <span className="flex items-center gap-1 text-xs text-success"><Check className="h-3 w-3" /> 已配置</span>
          )}
        </div>
      </section>

      {/* ── LLM 模型配置 ── */}
      <section className="rounded-xl border border-border bg-bg-card p-5 space-y-4">
        <div className="flex items-center justify-between">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Bot className="h-4 w-4 text-accent" /> AI 模型配置
            <span className="rounded bg-accent-dim px-1.5 py-0.5 text-[10px] text-accent">Copilot 引擎</span>
          </h2>
          {getLlmConfig() && (
            <button onClick={clearLlm} className="text-xs text-text-muted hover:text-danger">清除</button>
          )}
        </div>

        <p className="text-xs text-text-muted">
          配置 LLM 后，Copilot 对话窗口将接入 AI 模型，自动发现并调用数据库 MCP 工具，
          实现 AI 原生的智能对话。兼容任何 OpenAI-compatible API。
        </p>

        {/* 预设快捷 */}
        <div className="flex flex-wrap gap-2">
          {LLM_PRESETS.map((p) => (
            <button key={p.label} onClick={() => applyPreset(p)}
              className={`rounded-lg border px-2.5 py-1 text-xs transition-colors ${
                llmEndpoint === p.endpoint
                  ? 'border-accent bg-accent-dim text-accent'
                  : 'border-border bg-bg-panel text-text-secondary hover:border-accent'
              }`}>
              {p.label}
            </button>
          ))}
        </div>

        {/* Endpoint */}
        <div className="space-y-1.5">
          <label className="text-xs font-medium text-text-secondary">API Endpoint</label>
          <input value={llmEndpoint} onChange={(e) => setLlmEndpoint(e.target.value)}
            placeholder="https://api.openai.com/v1"
            className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
        </div>

        {/* API Key */}
        <div className="space-y-1.5">
          <label className="text-xs font-medium text-text-secondary">API Key</label>
          <input type="password" value={llmKey} onChange={(e) => setLlmKey(e.target.value)}
            placeholder="sk-..."
            className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          <p className="text-[11px] text-text-muted">本地模型（如 Ollama）可留空</p>
        </div>

        {/* Model */}
        <div className="space-y-1.5">
          <label className="text-xs font-medium text-text-secondary">模型名称</label>
          <input value={llmModel} onChange={(e) => setLlmModel(e.target.value)}
            placeholder="gpt-4o-mini"
            className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
        </div>

        {/* 操作按钮 */}
        <div className="flex items-center gap-3">
          <button onClick={saveLlm} disabled={!llmEndpoint || !llmModel}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {llmSaved ? <Check className="h-3.5 w-3.5" /> : <Bot className="h-3.5 w-3.5" />}
            {llmSaved ? '已保存' : '保存配置'}
          </button>
          <button onClick={testLlm} disabled={!llmEndpoint || !llmModel || testing}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40">
            <Zap className="h-3.5 w-3.5" /> {testing ? '测试中...' : '测试连接'}
          </button>
          {getLlmConfig() && !testing && (
            <span className="flex items-center gap-1 text-xs text-success"><Check className="h-3 w-3" /> 已启用</span>
          )}
        </div>

        {/* 测试结果 */}
        {testResult && (
          <div className={`rounded-lg px-3 py-2 text-xs ${testResult.startsWith('连接成功') ? 'bg-success/10 text-success' : 'bg-danger/10 text-danger'}`}>
            {testResult}
          </div>
        )}

        {/* 说明 */}
        <div className="rounded-lg bg-bg-base p-3 text-[11px] text-text-muted">
          <p className="mb-1 font-medium text-text-secondary">工作原理：</p>
          <p>1. Copilot 自动通过 MCP <code className="rounded bg-bg-hover px-0.5">tools/list</code> 发现数据库工具</p>
          <p>2. 用户消息 + 工具清单一并发给 LLM</p>
          <p>3. LLM 通过 Function Calling 自主调用 DSQP 操作</p>
          <p>4. 执行结果回传 LLM，生成自然语言回复</p>
        </div>
      </section>

      {/* ── 钩子挂载视图（plan26 3.8） ── */}
      <section className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <Puzzle className="h-4 w-4 text-accent" /> 钩子挂载
          {hooks && (
            <span className="rounded bg-accent-dim px-1.5 py-0.5 text-[10px] text-accent">
              {hooks.count} 个已注册
            </span>
          )}
        </h2>
        {hooksError && <p className="text-xs text-danger">{hooksError}</p>}
        {hooks && (
          <>
            <p className="text-xs text-text-muted">
              横切能力（权限/审计/加密/监控…）以 PksHook 插件形式挂在管道挂载点上，按注册顺序执行。
              未注册任何钩子 = 插件全关。
            </p>
            <div className="flex flex-wrap gap-1.5">
              {hooks.count === 0 ? (
                <span className="text-xs text-text-muted">无已注册钩子（插件全关，主流程直通）</span>
              ) : (
                hooks.hooks.map((name) => (
                  <code key={name} className="rounded bg-bg-panel border border-border px-2 py-0.5 text-xs text-text-secondary">
                    {name}
                  </code>
                ))
              )}
            </div>
            <details className="text-xs text-text-muted">
              <summary className="cursor-pointer select-none hover:text-text-secondary">
                10 个挂载点（管道②~⑤·节点）
              </summary>
              <ul className="mt-2 space-y-1">
                {hooks.mount_points.map((m) => (
                  <li key={m.name} className="flex items-baseline gap-2">
                    <code className="rounded bg-bg-hover px-1 text-[11px]">{m.name}</code>
                    <span className="text-[11px]">{m.desc}</span>
                    {m.short_circuit && (
                      <span className="rounded bg-warning/10 px-1 text-[10px] text-warning">可短路</span>
                    )}
                  </li>
                ))}
              </ul>
            </details>
          </>
        )}
      </section>

      {/* ── 速率限制（plan26 3.4） ── */}
      <section className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <Gauge className="h-4 w-4 text-accent" /> 速率限制
          {limits?.running && (
            <span className="rounded bg-success/15 px-1.5 py-0.5 text-[10px] text-success">
              运行中 · {limits.client_count} 个客户端
            </span>
          )}
        </h2>
        {limitsError && <p className="text-xs text-danger">{limitsError}</p>}
        {limits && !limits.running && (
          <p className="text-xs text-text-muted">{limits.message}</p>
        )}
        {limits?.running && (
          <>
            <p className="text-xs text-text-muted">
              窗口与请求数为运行时热调（A 类·即时生效，重启回落 pks.toml [rate_limit] 段基线）；
              max_clients / cleanup 为构建期固化参数（C 类，只读展示）。
            </p>
            <div className="grid grid-cols-2 gap-3">
              <label className="space-y-1">
                <span className="text-xs text-text-muted">window_secs（窗口秒数）</span>
                <input
                  type="number"
                  min={0}
                  value={limitWindow}
                  onChange={(e) => setLimitWindow(e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
                />
              </label>
              <label className="space-y-1">
                <span className="text-xs text-text-muted">max_requests（窗口内请求数）</span>
                <input
                  type="number"
                  min={0}
                  value={limitMaxReq}
                  onChange={(e) => setLimitMaxReq(e.target.value)}
                  className="w-full rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
                />
              </label>
            </div>
            <div className="flex items-center justify-between">
              <div className="flex gap-4 text-[11px] text-text-muted">
                <span>max_clients = {limits.max_clients}（只读）</span>
                <span>cleanup = {limits.cleanup_interval_secs}s（只读）</span>
              </div>
              <button
                onClick={saveLimits}
                className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover"
              >
                {limitsSaved ? <Check className="h-3 w-3" /> : null}
                {limitsSaved ? '已生效' : '热调生效'}
              </button>
            </div>
          </>
        )}
      </section>
    </div>
  )
}