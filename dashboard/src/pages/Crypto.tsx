import { useState, useEffect } from 'react'
import { Shield, Loader2, Play, Lock, Unlock, KeyRound, FileLock2 } from 'lucide-react'
import { api } from '../lib/api'

export default function Crypto() {
  const [info, setInfo] = useState<any>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState('')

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

  const [sm9Info, setSm9Info] = useState<any>(null)
  const [busy, setBusy] = useState('')

  async function load() {
    setLoading(true)
    try {
      const [cryptoResp, sm9Resp] = await Promise.all([api.getCrypto(), api.getSm9()])
      setInfo(cryptoResp.data)
      setSm9Info(sm9Resp.data)
      setError('')
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => { load() }, [])

  async function runSm3() {
    setBusy('sm3')
    try {
      const resp = await api.sm3Hash(sm3Input)
      setSm3Result(resp.data)
    } catch (e: any) { setSm3Result({ error: e.message }) } finally { setBusy('') }
  }

  async function runSm4() {
    setBusy('sm4')
    try {
      const resp = await api.sm4Encrypt(sm4Plaintext, sm4Key)
      setSm4Result(resp.data)
    } catch (e: any) { setSm4Result({ error: e.message }) } finally { setBusy('') }
  }

  async function runSm2() {
    setBusy('sm2')
    try {
      const resp = await api.sm2Sign(sm2Message)
      setSm2Result(resp.data)
    } catch (e: any) { setSm2Result({ error: e.message }) } finally { setBusy('') }
  }

  if (loading) return <div className="flex h-full items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
  if (error && !info) return <div className="flex h-full items-center justify-center text-danger">{error}</div>
  if (!info) return null

  const algos = [
    { key: 'sm2', icon: KeyRound, name: 'SM2', purpose: '公钥加密 / 签名 / 密钥交换', available: info.algorithms?.sm2?.available },
    { key: 'sm3', icon: FileLock2, name: 'SM3', purpose: '哈希（256 bit）', available: info.algorithms?.sm3?.available },
    { key: 'sm4', icon: Lock, name: 'SM4', purpose: '对称分组密码 (GCM/CBC/CTR)', available: info.algorithms?.sm4?.available },
    { key: 'sm9', icon: Unlock, name: 'SM9', purpose: '基于身份的密码 (IBS/IBE)', available: info.algorithms?.sm9?.available },
  ]

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Shield className="h-5 w-5 text-accent" /> 国密安全
      </h1>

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
          <button onClick={runSm3} disabled={busy === 'sm3'}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {busy === 'sm3' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 计算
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
          <button onClick={runSm4} disabled={busy === 'sm4'}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {busy === 'sm4' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 加密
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
          <button onClick={runSm2} disabled={busy === 'sm2'}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {busy === 'sm2' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 签名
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

      {/* 安全配置 */}
      {info.notes && (
        <div className="rounded-xl border border-border bg-bg-card p-4">
          <h2 className="text-sm font-medium text-text-primary">安全配置</h2>
          <div className="mt-2 space-y-1 text-sm">
            <Row label="密钥零化" value={info.notes.key_zeroize ? '已启用' : '未启用'} />
            <Row label="TLS 最低版本" value={info.notes.tls_min_version} />
          </div>
        </div>
      )}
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