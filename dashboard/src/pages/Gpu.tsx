import { useState, useEffect } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Zap, Save, RefreshCw, Loader2, CheckCircle, XCircle } from 'lucide-react'
import { api } from '../lib/api'

const THRESHOLD_LABELS: Record<string, { label: string; desc: string }> = {
  distance: { label: '向量距离', desc: '候选向量数超过此值走 GPU' },
  bm25: { label: 'BM25 评分', desc: 'posting 数超过此值走 GPU' },
  scan: { label: '全表扫描', desc: '行数超过此值走 GPU' },
  insert: { label: '批量插入', desc: '行数超过此值走 GPU（当前固定 CPU）' },
  sm2_verify: { label: 'SM2 验签', desc: '签名数（实测 GPU 无效，固定 CPU）' },
  sm3_hash: { label: 'SM3 哈希', desc: '消息数超过此值走 GPU' },
  sm9_verify: { label: 'SM9 验签', desc: '签名数超过此值走 GPU' },
}

export default function Gpu() {
  // 阈值是编辑器：查询结果仅回填，保存后 refetch（不自动刷新避免覆盖编辑）
  const gpuQuery = useQuery({
    queryKey: ['gpu'],
    queryFn: () => api.getGpu().then((r) => r.data),
  })
  const [info, setInfo] = useState<any>(null)
  const [thresholds, setThresholds] = useState<Record<string, number>>({})
  const loading = gpuQuery.isPending
  const error = gpuQuery.error?.message || ''
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)

  useEffect(() => {
    if (gpuQuery.data) {
      setInfo(gpuQuery.data)
      setThresholds(gpuQuery.data.thresholds)
    }
  }, [gpuQuery.data])

  function load() {
    gpuQuery.refetch()
  }

  async function save() {
    setSaving(true)
    setSaved(false)
    try {
      const resp = await api.setGpuThresholds(thresholds)
      setThresholds(resp.data)
      setSaved(true)
      setTimeout(() => setSaved(false), 3000)
    } catch (e: any) {
      gpuQuery.refetch()
    } finally {
      setSaving(false)
    }
  }

  if (loading) return <div className="flex h-full items-center justify-center"><Loader2 className="h-5 w-5 animate-spin text-text-muted" /></div>
  if (error && !info) return <div className="flex h-full items-center justify-center text-danger">{error}</div>
  if (!info) return null

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Zap className="h-5 w-5 text-accent" /> GPU 加速
        </h1>
        <div className="flex gap-2">
          <button onClick={load} className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover">
            <RefreshCw className="h-3 w-3" /> 刷新
          </button>
          <button onClick={save} disabled={saving}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
            {saving ? <Loader2 className="h-3 w-3 animate-spin" /> : saved ? <CheckCircle className="h-3 w-3" /> : <Save className="h-3 w-3" />}
            {saved ? '已保存' : '应用阈值'}
          </button>
        </div>
      </div>

      {/* 状态卡片 */}
      <div className="grid grid-cols-3 gap-4">
        <StatCard label="GPU 可用" value={info.available ? '是' : '否'} ok={info.available} />
        <StatCard label="Feature 编译" value={info.feature_enabled ? '已启用' : '未启用'} ok={info.feature_enabled} />
        <StatCard label="后端" value={info.backend} ok={info.backend === 'vulkan'} />
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}

      {/* 阈值配置 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        <h2 className="mb-4 text-sm font-medium text-text-primary">加速阈值</h2>
        <div className="space-y-3">
          {Object.entries(thresholds).map(([key, val]) => {
            const meta = THRESHOLD_LABELS[key] || { label: key, desc: '' }
            return (
              <div key={key} className="flex items-center gap-4 border-b border-border/50 pb-3 last:border-0">
                <div className="flex-1">
                  <div className="text-sm text-text-primary">{meta.label}</div>
                  <div className="text-xs text-text-muted">{meta.desc}</div>
                </div>
                <input type="number" value={val}
                  onChange={(e) => setThresholds({ ...thresholds, [key]: Number(e.target.value) })}
                  className="w-28 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-right text-sm font-mono text-text-primary focus:border-accent focus:outline-none" />
              </div>
            )
          })}
        </div>
      </div>

      {/* 说明 */}
      {info.notes && (
        <div className="rounded-xl border border-warning/30 bg-warning/5 p-4">
          <h3 className="mb-2 text-sm font-medium text-warning">说明</h3>
          {Object.entries(info.notes).map(([k, v]) => (
            <p key={k} className="text-xs text-text-secondary">• {String(v)}</p>
          ))}
        </div>
      )}
    </div>
  )
}

function StatCard({ label, value, ok }: { label: string; value: string; ok: boolean }) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-4">
      <div className="flex items-center justify-between">
        <span className="text-xs text-text-muted">{label}</span>
        {ok ? <CheckCircle className="h-4 w-4 text-success" /> : <XCircle className="h-4 w-4 text-text-muted" />}
      </div>
      <p className={`mt-2 text-lg font-semibold ${ok ? 'text-success' : 'text-text-secondary'}`}>{value}</p>
    </div>
  )
}