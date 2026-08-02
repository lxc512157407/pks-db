import { useState } from 'react'
import { MapPin, Play, Loader2, CheckCircle, Box, Crosshair, Hammer } from 'lucide-react'
import { db } from '../lib/api'

const TABS = [
  { id: 'build', label: '构建索引', icon: Hammer, desc: '为 Point/Rect 列构建 R-Tree 空间索引' },
  { id: 'bbox', label: '范围搜索', icon: Box, desc: '查询指定矩形范围内的所有对象 (bbox)' },
  { id: 'knn', label: 'KNN 搜索', icon: Crosshair, desc: '查询距离指定点最近的 K 个对象' },
] as const

export default function Spatial() {
  const [tab, setTab] = useState<string>('build')
  const [table, setTable] = useState('')
  const [column, setColumn] = useState('')

  // bbox: [xmin, ymin, xmax, ymax]
  const [xmin, setXmin] = useState('0')
  const [ymin, setYmin] = useState('0')
  const [xmax, setXmax] = useState('100')
  const [ymax, setYmax] = useState('100')

  // knn: point [x, y] + top_k
  const [px, setPx] = useState('50')
  const [py, setPy] = useState('50')
  const [topK, setTopK] = useState(10)

  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      let resp
      if (tab === 'build') {
        resp = await db.dsqp('actuate', { action: 'spatial_build_index', table, column })
      } else if (tab === 'bbox') {
        const bbox = [Number(xmin), Number(ymin), Number(xmax), Number(ymax)]
        if (bbox.some(isNaN)) throw new Error('bbox 坐标必须是数字')
        resp = await db.dsqp('actuate', { action: 'spatial_search', table, column, bbox })
      } else {
        const point = [Number(px), Number(py)]
        if (point.some(isNaN)) throw new Error('坐标必须是数字')
        resp = await db.dsqp('actuate', { action: 'spatial_knn', table, column, point, top_k: topK })
      }
      setResult(resp)
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  const currentTab = TABS.find((t) => t.id === tab)!

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <MapPin className="h-5 w-5 text-accent" /> 空间检索
      </h1>

      {/* Tab */}
      <div className="grid grid-cols-3 gap-3">
        {TABS.map((t) => (
          <button key={t.id} onClick={() => { setTab(t.id); setResult(null) }}
            className={`rounded-xl border p-4 text-left transition-colors ${
              tab === t.id ? 'border-accent bg-accent-dim' : 'border-border bg-bg-card hover:border-accent/50'
            }`}>
            <t.icon className={`mb-2 h-5 w-5 ${tab === t.id ? 'text-accent' : 'text-text-muted'}`} />
            <div className={`text-sm font-medium ${tab === t.id ? 'text-accent' : 'text-text-primary'}`}>{t.label}</div>
            <div className="text-[11px] text-text-muted">{t.desc}</div>
          </button>
        ))}
      </div>

      {/* 参数 */}
      <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
        <h2 className="text-sm font-medium text-text-primary">{currentTab.label} 参数</h2>

        <div className="grid grid-cols-2 gap-3">
          <div className="space-y-1">
            <label className="text-xs text-text-secondary">列存表名 *</label>
            <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="locations"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>
          <div className="space-y-1">
            <label className="text-xs text-text-secondary">空间列名 *</label>
            <input value={column} onChange={(e) => setColumn(e.target.value)} placeholder="geom"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>
        </div>

        {/* bbox 参数 */}
        {tab === 'bbox' && (
          <div className="space-y-2">
            <label className="text-xs font-medium text-text-secondary">矩形范围 (bbox)</label>
            <div className="grid grid-cols-4 gap-2">
              {[
                { label: 'X min', val: xmin, set: setXmin },
                { label: 'Y min', val: ymin, set: setYmin },
                { label: 'X max', val: xmax, set: setXmax },
                { label: 'Y max', val: ymax, set: setYmax },
              ].map((f) => (
                <div key={f.label} className="space-y-1">
                  <label className="text-[11px] text-text-muted">{f.label}</label>
                  <input type="number" step="any" value={f.val} onChange={(e) => f.set(e.target.value)}
                    className="w-full rounded-lg border border-border bg-bg-panel px-2.5 py-2 font-mono text-sm focus:border-accent focus:outline-none" />
                </div>
              ))}
            </div>
            <p className="text-[11px] text-text-muted">格式：[xmin, ymin, xmax, ymax]，查询完全落在此矩形内的对象</p>
          </div>
        )}

        {/* KNN 参数 */}
        {tab === 'knn' && (
          <div className="grid grid-cols-3 gap-3">
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">中心点 X</label>
              <input type="number" step="any" value={px} onChange={(e) => setPx(e.target.value)}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-sm focus:border-accent focus:outline-none" />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">中心点 Y</label>
              <input type="number" step="any" value={py} onChange={(e) => setPy(e.target.value)}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-sm focus:border-accent focus:outline-none" />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">Top-K (上限 1000)</label>
              <input type="number" min="1" max="1000" value={topK} onChange={(e) => setTopK(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>
          </div>
        )}

        {/* 构建索引说明 */}
        {tab === 'build' && (
          <div className="rounded-lg bg-bg-panel p-3 text-xs text-text-muted">
            <p className="mb-1 font-medium text-text-secondary">前置条件：</p>
            <p>1. 先用「列式存储」页创建列存表，包含 Point 或 Rect 类型的空间列</p>
            <p>2. 写入空间数据后，在此构建 R-Tree 索引</p>
            <p>3. 索引缓存 key 为 <code className="rounded bg-bg-base px-1">{'{table}::{column}'}</code>，重复构建幂等</p>
          </div>
        )}

        <button onClick={execute} disabled={busy || !table || !column}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
          执行
        </button>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> {currentTab.label} 完成
          </h3>
          <pre className="mt-2 max-h-80 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}