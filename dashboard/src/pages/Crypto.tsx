import { useState, useEffect, useRef } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Shield, Loader2, Play, Lock, Unlock, KeyRound, FileLock2, Save, AlertTriangle, Info } from 'lucide-react'
import { api } from '../lib/api'

type Tab = 'tools' | 'policy'

export default function Crypto() {
  const [tab, setTab] = useState<Tab>('tools')

  // ── Tab 1: 自检工具 —— 服务端状态 useQuery 化（plan31 3.3） ──
  const cryptoQuery = useQuery({
    queryKey: ['crypto'],
    queryFn: () => api.getCrypto().then((r) => r.data),
  })
  const sm9Query = useQuery({
    queryKey: ['sm9'],
    queryFn: () => api.getSm9().then((r) => r.data),
    retry: false, // SM9 未配置 4xx 是常态
  })
  const info = cryptoQuery.data ?? null
  const sm9Info = sm9Query.data ?? null
  const toolsLoading = cryptoQuery.isPending
  const toolsError = cryptoQuery.error?.message || ''

  function loadTools() {
    cryptoQuery.refetch()
    sm9Query.refetch()
  }

  // SM3 自检
  const [sm3Input, setSm3Input] = useState('hello pks-db')
  const [sm3Result, setSm3Result] = useState<any>(null)

  // SM4 自检
  const [sm4Plaintext, setSm4Plaintext] = useState('secret message')
  const [sm4Key, setSm4Key] = useState('01000000000000000000000000000000')
  const [sm4Result, setSm4Result] = useState<any>(null)

  // SM2 自检
  const [sm2Message, setSm2Message] = useState('pks-db dashboard self-test')
  const [sm2Result, setSm2Result] = useState<any>(null)

  const [toolsBusy, setToolsBusy] = useState('')

  // ── Tab 2: 安全策略 ──
  const [policyConfig, setPolicyConfig] = useState<Record<string, any>>({})
  const [policyFileInfo, setPolicyFileInfo] = useState<{ path: string; exists: boolean } | null>(null)
  const [policyLoading, setPolicyLoading] = useState(false)
  const [policySaving, setPolicySaving] = useState(false)
  const [policySaved, setPolicySaved] = useState(false)
  const [policyError, setPolicyError] = useState('')
  const [policyResult, setPolicyResult] = useState<any>(null)
  const [signEnabled, setSignEnabled] = useState<boolean | null>(null)
  const [signLoading, setSignLoading] = useState('')
  const [envCreds, setEnvCreds] = useState<any[]>([])
  const [envLoading, setEnvLoading] = useState(true)
  const [encryptionConfirm, setEncryptionConfirm] = useState(false)
  const policyLoadedRef = useRef(false)

  // Tab 1 加载（启动时执行一次）
  // Tab 2 切换时加载
  useEffect(() => {
    if (tab === 'policy' && !policyLoadedRef.current) {
      loadPolicy()
    }
  }, [tab])

  // ── Tab 1 逻辑（loadTools 已由 useQuery 取代，按钮重试走 refetch）──

  async function runSm3() {
    setToolsBusy('sm3')
    try {
      const resp = await api.sm3Hash(sm3Input)
      setSm3Result(resp.data)
    } catch (e: any) { setSm3Result({ error: e.message }) } finally { setToolsBusy('') }
  }

  async function runSm4() {
    setToolsBusy('sm4')
    try {
      const resp = await api.sm4Encrypt(sm4Plaintext, sm4Key)
      setSm4Result(resp.data)
    } catch (e: any) { setSm4Result({ error: e.message }) } finally { setToolsBusy('') }
  }

  async function runSm2() {
    setToolsBusy('sm2')
    try {
      const resp = await api.sm2Sign(sm2Message)
      setSm2Result(resp.data)
    } catch (e: any) { setSm2Result({ error: e.message }) } finally { setToolsBusy('') }
  }

  // ── Tab 2 逻辑 ──

  async function loadPolicy() {
    setPolicyLoading(true)
    setEnvLoading(true)
    setPolicyError('')
    try {
      const [cfgResp, cryptoResp, envResp] = await Promise.all([
        api.getConfig().catch(() => null),
        api.getCrypto().catch(() => null),
        api.cryptoEnvStatus().catch(() => null),
      ])
      if (cfgResp?.data?.config) {
        setPolicyConfig(cfgResp.data.config)
        setPolicyFileInfo(cfgResp.data.file)
      }
      // 从 crypto 响应读取 sign_enabled
      if (cryptoResp?.data?.notes?.sign_enabled !== undefined) {
        setSignEnabled(cryptoResp.data.notes.sign_enabled)
      }
      if (envResp?.data?.credentials) {
        setEnvCreds(envResp.data.credentials)
      }
      policyLoadedRef.current = true
    } catch (e: any) {
      setPolicyError(e.message)
    } finally {
      setPolicyLoading(false)
      setEnvLoading(false)
    }
  }

  async function savePolicy() {
    setPolicySaving(true)
    setPolicySaved(false)
    setPolicyResult(null)
    setEncryptionConfirm(false)
    try {
      const resp = await api.putConfig(policyConfig, true)
      setPolicyResult(resp.data)
      setPolicySaved(true)
      setTimeout(() => setPolicySaved(false), 5000)
    } catch (e: any) {
      setPolicyError(e.message)
    } finally {
      setPolicySaving(false)
    }
  }

  async function toggleSign() {
    if (signEnabled === null) return
    setSignLoading('toggle')
    try {
      const resp = await api.cryptoSignToggle(!signEnabled)
      setSignEnabled(resp.data.sign_enabled)
    } catch (e: any) {
      setPolicyError(e.message)
    } finally {
      setSignLoading('')
    }
  }

  function updateField(section: string, field: string, value: any) {
    setPolicyConfig((prev) => {
      const s = prev[section]
      if (s && typeof s === 'object' && !Array.isArray(s)) {
        return { ...prev, [section]: { ...s, [field]: value } }
      }
      return { ...prev, [section]: value }
    })
  }

  // ── 通用组件 ──

  function Toggle({ value, onChange, label, danger }: { value: boolean; onChange: (v: boolean) => void; label: string; danger?: boolean }) {
    return (
      <div className="flex items-center justify-between py-0.5">
        <span className={`text-xs ${danger ? 'text-danger' : 'text-text-muted'}`}>{label}</span>
        <button onClick={() => onChange(!value)}
          className={`flex items-center gap-1.5 rounded px-2 py-0.5 text-xs transition-colors ${
            value
              ? danger
                ? 'bg-danger/20 text-danger'
                : 'bg-success/20 text-success'
              : 'bg-bg-hover text-text-muted'
          }`}>
          {value ? 'ON' : 'OFF'}
        </button>
      </div>
    )
  }

  // ── 渲染 ──

  if (toolsLoading && tab === 'tools') {
    return <div className="flex h-full items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
  }

  const algos = [
    { key: 'sm2', icon: KeyRound, name: 'SM2', purpose: '公钥加密 / 签名 / 密钥交换', available: info?.algorithms?.sm2?.available },
    { key: 'sm3', icon: FileLock2, name: 'SM3', purpose: '哈希（256 bit）', available: info?.algorithms?.sm3?.available },
    { key: 'sm4', icon: Lock, name: 'SM4', purpose: '对称分组密码 (GCM/CBC/CTR)', available: info?.algorithms?.sm4?.available },
    { key: 'sm9', icon: Unlock, name: 'SM9', purpose: '基于身份的密码 (IBS/IBE)', available: info?.algorithms?.sm9?.available },
  ]

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Shield className="h-5 w-5 text-accent" /> 国密安全
      </h1>

      {/* Tab 切换器 */}
      <div className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel p-1">
        <button
          onClick={() => setTab('tools')}
          className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
            tab === 'tools'
              ? 'bg-accent text-white'
              : 'text-text-secondary hover:text-text-primary'
          }`}>
          自检工具
        </button>
        <button
          onClick={() => setTab('policy')}
          className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
            tab === 'policy'
              ? 'bg-accent text-white'
              : 'text-text-secondary hover:text-text-primary'
          }`}>
          安全策略配置
        </button>
      </div>

      {tab === 'tools' && (
        <div className="space-y-4">
          {toolsError && !info && (
            <div className="space-y-2 rounded-xl border border-danger/30 bg-danger/5 p-4 text-sm text-danger">
              <p>{toolsError}</p>
              {toolsError.includes('404') && (
                <p className="text-xs text-text-muted">
                  国密功能未编译进当前服务端（crypto-gm feature 编译期门控）——
                  页面灰显不可用是预期行为；需要国密请启用 feature 重新构建。
                </p>
              )}
              <button onClick={loadTools} className="underline">重试</button>
            </div>
          )}

          {info && (
            <>
              {/* 插件状态 */}
              <div className="grid grid-cols-4 gap-4">
                {algos.map((a) => (
                  <div key={a.key} className="rounded-xl border border-border bg-bg-card p-4">
                    <div className="flex items-center justify-between">
                      <a.icon className={`h-5 w-5 ${a.available ? 'text-success' : 'text-text-muted'}`} />
                      {a.available
                        ? <span className="rounded bg-success/20 px-1.5 py-0.5 text-[10px] text-success">可用</span>
                        : <span className="rounded bg-bg-hover px-1.5 py-0.5 text-[10px] text-text-muted">不可用</span>}
                    </div>
                    <p className="mt-2 text-sm font-medium text-text-primary">{a.name}</p>
                    <p className="text-xs text-text-muted">{a.purpose}</p>
                  </div>
                ))}
              </div>

              {/* SM3 自检 */}
              <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
                <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                  <FileLock2 className="h-4 w-4 text-accent" /> SM3 哈希自检
                </h2>
                <div className="flex gap-2">
                  <input value={sm3Input} onChange={(e) => setSm3Input(e.target.value)} placeholder="输入文本..."
                    className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                  <button onClick={runSm3} disabled={toolsBusy === 'sm3'}
                    className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
                    {toolsBusy === 'sm3' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 计算
                  </button>
                </div>
                {sm3Result && <ResultBlock result={sm3Result} />}
              </div>

              {/* SM4 自检 */}
              <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
                <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                  <Lock className="h-4 w-4 text-accent" /> SM4-CBC 加解密自检
                </h2>
                <div className="flex gap-2">
                  <input value={sm4Plaintext} onChange={(e) => setSm4Plaintext(e.target.value)} placeholder="明文..."
                    className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                  <input value={sm4Key} onChange={(e) => setSm4Key(e.target.value)} placeholder="hex key (32 chars)"
                    className="w-56 rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-xs focus:border-accent focus:outline-none" />
                  <button onClick={runSm4} disabled={toolsBusy === 'sm4'}
                    className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
                    {toolsBusy === 'sm4' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 加密
                  </button>
                </div>
                {sm4Result && <ResultBlock result={sm4Result} />}
              </div>

              {/* SM2 自检 */}
              <div className="rounded-xl border border-border bg-bg-card p-4 space-y-3">
                <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                  <KeyRound className="h-4 w-4 text-accent" /> SM2 签名验签自检
                </h2>
                <div className="flex gap-2">
                  <input value={sm2Message} onChange={(e) => setSm2Message(e.target.value)} placeholder="签名消息..."
                    className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
                  <button onClick={runSm2} disabled={toolsBusy === 'sm2'}
                    className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
                    {toolsBusy === 'sm2' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 签名
                  </button>
                </div>
                {sm2Result && <ResultBlock result={sm2Result} />}
              </div>

              {/* SM9 信息 */}
              {sm9Info && (
                <div className="rounded-xl border border-border bg-bg-card p-4">
                  <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                    <Unlock className="h-4 w-4 text-accent" /> SM9 状态
                  </h2>
                  <div className="mt-2 space-y-1 text-sm">
                    <Row label="配对运算" value={sm9Info.pairing_available ? '可用' : '不可用'} />
                    <Row label="用途" value={sm9Info.purpose} />
                  </div>
                </div>
              )}

              {/* 安全配置（只读摘要） */}
              {info.notes && (
                <div className="rounded-xl border border-border bg-bg-card p-4">
                  <h2 className="text-sm font-medium text-text-primary">安全配置</h2>
                  <div className="mt-2 space-y-1 text-sm">
                    <Row label="密钥零化" value={info.notes.key_zeroize ? '已启用' : '未启用'} />
                    <Row label="TLS 最低版本" value={info.notes.tls_min_version} />
                    {info.notes.sign_enabled !== undefined && (
                      <Row label="CryptoGuard 签名" value={info.notes.sign_enabled ? '已启用' : '未启用'} />
                    )}
                  </div>
                </div>
              )}
            </>
          )}
        </div>
      )}

      {tab === 'policy' && (
        <div className="space-y-4">
          {policyLoading && (
            <div className="flex h-full items-center justify-center">
              <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
            </div>
          )}

          {!policyLoading && policyError && Object.keys(policyConfig).length === 0 && (
            <div className="flex h-full items-center justify-center text-danger">{policyError}</div>
          )}

          {!policyLoading && (
            <>
              {/* ── 区域 1：传输安全 ── */}
              <PolicySection title="传输安全" desc="TLS 版本与 Actuate 操作白名单" Icon={Lock}>
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-text-muted">tls_min_version</span>
                    <select
                      value={policyConfig.security?.tls_min_version || '1.3'}
                      onChange={(e) => updateField('security', 'tls_min_version', e.target.value)}
                      className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-primary focus:border-accent focus:outline-none">
                      <option value="1.2">1.2</option>
                      <option value="1.3">1.3</option>
                    </select>
                  </div>
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-text-muted">key_zeroize</span>
                    <Toggle
                      value={policyConfig.security?.key_zeroize ?? true}
                      onChange={(v) => updateField('security', 'key_zeroize', v)}
                      label="SM2/SM9 私钥使用后零化"
                    />
                  </div>
                </div>
              </PolicySection>

              {/* ── 区域 2：密钥安全 ── */}
              <PolicySection title="密钥安全" desc="CryptoGuard 签名运行时开关" Icon={KeyRound}>
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between">
                    <div>
                      <span className="text-xs text-text-muted">sign_enabled</span>
                      <p className="text-[10px] text-text-muted">SM2 签名完整性校验（需 PKSDB_CRYPTO_GUARD=1）</p>
                    </div>
                    {signEnabled !== null ? (
                      <button
                        onClick={toggleSign}
                        disabled={signLoading === 'toggle'}
                        className={`flex items-center gap-1.5 rounded px-2 py-0.5 text-xs transition-colors disabled:opacity-40 ${
                          signEnabled ? 'bg-success/20 text-success' : 'bg-bg-hover text-text-muted'
                        }`}>
                        {signLoading === 'toggle' ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                        {signEnabled ? 'ON' : 'OFF'}
                      </button>
                    ) : (
                      <span className="text-[10px] text-text-muted">CryptoGuard 未初始化</span>
                    )}
                  </div>
                </div>
              </PolicySection>

              {/* ── 区域 3：存储加密 ── */}
              <PolicySection title="存储加密" desc="Bitcask 存储层加密与压缩" Icon={FileLock2}>
                <div className="space-y-1.5">
                  <Toggle
                    value={policyConfig.bitcask?.enable_encryption ?? false}
                    onChange={(v) => { setEncryptionConfirm(false); updateField('bitcask', 'enable_encryption', v); }}
                    label="enable_encryption"
                    danger
                  />
                  {!encryptionConfirm && (policyConfig.bitcask?.enable_encryption === true) && (
                    <div className="rounded-lg border border-danger/30 bg-danger/5 p-3 space-y-2">
                      <div className="flex items-start gap-2 text-xs text-danger">
                        <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                        <div>
                          <p className="font-medium">开启存储加密涉及全量数据重写</p>
                          <p className="mt-1 text-danger/80">切换前请确认已备份数据。热切期间写性能可能下降。</p>
                        </div>
                      </div>
                      <button
                        onClick={() => setEncryptionConfirm(true)}
                        className="rounded-lg border border-danger bg-danger/10 px-3 py-1.5 text-xs text-danger hover:bg-danger/20">
                        我已了解风险，确认开启
                      </button>
                    </div>
                  )}
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-text-muted">crypto_provider</span>
                    <select
                      value={policyConfig.bitcask?.crypto_provider || 'gmcrypto'}
                      onChange={(e) => updateField('bitcask', 'crypto_provider', e.target.value)}
                      className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-primary focus:border-accent focus:outline-none">
                      <option value="gmcrypto">gmcrypto</option>
                      <option value="internal">internal</option>
                    </select>
                  </div>
                  <Toggle
                    value={policyConfig.bitcask?.enable_compression ?? false}
                    onChange={(v) => updateField('bitcask', 'enable_compression', v)}
                    label="enable_compression (LZ4)"
                  />
                </div>
              </PolicySection>

              {/* ── 区域 4：Actuate 白名单 ── */}
              <PolicySection title="Actuate 白名单" desc="允许执行的 Actuate 操作名（逗号分隔，仅允许字母数字/_-.)" Icon={AlertTriangle}>
                <div className="space-y-1.5">
                  <input
                    value={policyConfig.security?.actuate_whitelist || ''}
                    onChange={(e) => updateField('security', 'actuate_whitelist', e.target.value)}
                    placeholder="例：admin_backup,admin_restore"
                    className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-xs focus:border-accent focus:outline-none"
                  />
                  <p className="text-[10px] text-text-muted">
                    留空 = 不允许任何 Actuate 操作。仅允许字母数字、下划线、连字符、点号。
                  </p>
                </div>
              </PolicySection>

              {/* ── 区域 5：加密凭据 ── */}
              <PolicySection title="加密凭据" desc="启动期环境变量状态（无法热改，Dashboard 只展示是否已设置）" Icon={Info}>
                {envLoading ? (
                  <div className="flex items-center gap-2 py-2">
                    <Loader2 className="h-4 w-4 animate-spin text-text-muted" />
                    <span className="text-xs text-text-muted">加载凭据状态...</span>
                  </div>
                ) : (
                  <div className="space-y-2">
                    <div className="rounded-lg border border-info/30 bg-info/5 p-3 text-xs text-info">
                      凭据为启动期环境变量，无法热改，请在 pks.toml 同级环境或 systemd unit 中配置。
                    </div>
                    <div className="overflow-x-auto">
                      <table className="w-full text-xs">
                        <thead>
                          <tr className="border-b border-border text-text-muted">
                            <th className="pb-1.5 text-left font-medium">环境变量</th>
                            <th className="pb-1.5 text-left font-medium">用途</th>
                            <th className="pb-1.5 text-left font-medium">模块</th>
                            <th className="pb-1.5 text-right font-medium">状态</th>
                          </tr>
                        </thead>
                        <tbody>
                          {envCreds.map((c: any) => (
                            <tr key={c.name} className="border-b border-border/50 last:border-0">
                              <td className="py-1.5 font-mono text-text-primary">{c.name}</td>
                              <td className="py-1.5 text-text-secondary">{c.purpose}</td>
                              <td className="py-1.5 font-mono text-text-muted">{c.module}</td>
                              <td className="py-1.5 text-right">
                                {c.set ? (
                                  <span className="rounded bg-success/20 px-1.5 py-0.5 text-[10px] text-success">已设置</span>
                                ) : (
                                  <span className="rounded bg-bg-hover px-1.5 py-0.5 text-[10px] text-text-muted">未设置</span>
                                )}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                    <div className="text-right text-[10px] text-text-muted">
                      {envCreds.filter((c: any) => c.set).length} / {envCreds.length} 已设置
                    </div>
                  </div>
                )}
              </PolicySection>

              {/* 保存栏 */}
              <div className="sticky bottom-0 flex items-center justify-between rounded-xl border border-border bg-bg-card p-3">
                <div className="flex items-center gap-2">
                  {policyFileInfo && (
                    <span className={`flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-[10px] ${
                      policyFileInfo.exists ? 'border-success/30 bg-success/5 text-success' : 'border-warning/30 bg-warning/5 text-warning'
                    }`}>
                      {policyFileInfo.exists ? '配置文件已存在' : '配置文件不存在（保存后将创建）'}
                    </span>
                  )}
                  {policyResult && (
                    <span className={`rounded-lg border px-3 py-1.5 text-[10px] ${
                      policyResult.applied ? 'border-success/30 bg-success/5 text-success' : 'border-danger/30 bg-danger/5 text-danger'
                    }`}>
                      {policyResult.applied ? '已应用' : ''}
                      {policyResult.persisted ? ' · 已落盘' : policyResult.persist_error ? ` · 落盘失败: ${policyResult.persist_error}` : ''}
                    </span>
                  )}
                </div>
                <div className="flex items-center gap-2">
                  {policyError && <span className="text-xs text-danger">{policyError}</span>}
                  <button
                    onClick={savePolicy}
                    disabled={policySaving}
                    className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
                    {policySaving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : policySaved ? <Save className="h-3.5 w-3.5" /> : <Save className="h-3.5 w-3.5" />}
                    {policySaved ? '已保存' : '保存并落盘'}
                  </button>
                </div>
              </div>
            </>
          )}
        </div>
      )}
    </div>
  )
}

// ── 子组件 ──

function PolicySection({ title, desc, Icon, children }: {
  title: string
  desc: string
  Icon: React.ComponentType<{ className?: string }>
  children: React.ReactNode
}) {
  return (
    <div className="rounded-xl border border-border bg-bg-card">
      <div className="border-b border-border px-4 py-2.5">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <Icon className="h-4 w-4 text-accent" /> {title}
        </h2>
        <p className="text-[11px] text-text-muted">{desc}</p>
      </div>
      <div className="p-3">
        {children}
      </div>
    </div>
  )
}

function ResultBlock({ result }: { result: any }) {
  if (result.error) return <pre className="rounded-lg bg-bg-base p-3 font-mono text-xs text-danger">{result.error}</pre>
  return <pre className="rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary overflow-auto max-h-48">{JSON.stringify(result, null, 2)}</pre>
}

function Row({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between border-b border-border/50 pb-1 last:border-0">
      <span className="text-text-muted">{label}</span>
      <span className="text-text-primary">{value}</span>
    </div>
  )
}
