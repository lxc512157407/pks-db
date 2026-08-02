import { useState } from 'react'
import { Upload, Loader2, CheckCircle, FileJson, AlertTriangle } from 'lucide-react'
import { db } from '../lib/api'

const EXAMPLE = [
  { name: '张三', age: 28, city: '北京' },
  { name: '李四', age: 32, city: '上海' },
  { name: '王五', age: 25, city: '深圳' },
]

export default function BulkImport() {
  const [table, setTable] = useState('')
  const [mode, setMode] = useState<'insert' | 'upsert'>('insert')
  const [jsonData, setJsonData] = useState(JSON.stringify(EXAMPLE, null, 2))
  const [batchSize, setBatchSize] = useState(100)
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      let records: any[]
      try { records = JSON.parse(jsonData) } catch { throw new Error('JSON 格式错误') }
      if (!Array.isArray(records)) throw new Error('数据必须是 JSON 数组')

      const resp = await db.dsqp(mode === 'insert' ? 'insert' : 'update', {
        table,
        data: records,
        batch_size: batchSize,
      })
      setResult({ total: records.length, ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy(false) }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Upload className="h-5 w-5 text-accent" /> 批量导入
      </h1>

      <div className="grid grid-cols-3 gap-4">
        <div className="col-span-2 space-y-3">
          {/* 数据编辑 */}
          <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
            <div className="flex items-center justify-between">
              <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                <FileJson className="h-4 w-4 text-accent" /> JSON 数据
              </h2>
              <div className="flex items-center gap-2">
                <button onClick={() => setJsonData(JSON.stringify(EXAMPLE, null, 2))}
                  className="rounded border border-border px-2 py-1 text-[11px] text-text-secondary hover:bg-bg-hover">示例</button>
                <span className="text-[11px] text-text-muted">
                  {jsonData.trim() ? `${jsonData.split('\n').length} 行` : ''}
                </span>
              </div>
            </div>
            <textarea value={jsonData} onChange={(e) => setJsonData(e.target.value)} rows={14}
              className="w-full rounded-lg border border-border bg-bg-panel p-3 font-mono text-xs leading-relaxed focus:border-accent focus:outline-none" />
          </div>
        </div>

        <div className="space-y-4">
          {/* 参数配置 */}
          <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
            <h2 className="text-sm font-medium text-text-primary">导入参数</h2>

            <div className="space-y-1">
              <label className="text-xs text-text-secondary">目标表 *</label>
              <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="表名"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>

            <div className="space-y-1">
              <label className="text-xs text-text-secondary">模式</label>
              <div className="flex gap-2">
                <button onClick={() => setMode('insert')}
                  className={`flex-1 rounded-lg border px-3 py-2 text-xs transition-colors ${
                    mode === 'insert' ? 'border-accent bg-accent-dim text-accent' : 'border-border bg-bg-panel text-text-secondary'
                  }`}>
                  INSERT
                </button>
                <button onClick={() => setMode('upsert')}
                  className={`flex-1 rounded-lg border px-3 py-2 text-xs transition-colors ${
                    mode === 'upsert' ? 'border-accent bg-accent-dim text-accent' : 'border-border bg-bg-panel text-text-secondary'
                  }`}>
                  UPSERT
                </button>
              </div>
              <p className="text-[11px] text-text-muted">
                {mode === 'insert' ? '纯插入，主键冲突时报错' : '存在则更新，不存在则插入'}
              </p>
            </div>

            <div className="space-y-1">
              <label className="text-xs text-text-secondary">批次大小</label>
              <input type="number" value={batchSize} onChange={(e) => setBatchSize(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
            </div>

            <button onClick={execute} disabled={busy || !table || !jsonData.trim()}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
              执行导入
            </button>
          </div>

          {/* 提示 */}
          <div className="rounded-xl border border-warning/30 bg-warning/5 p-3">
            <div className="flex items-center gap-1.5 text-xs text-warning">
              <AlertTriangle className="h-3.5 w-3.5" />
              批量导入注意事项
            </div>
            <ul className="mt-1.5 space-y-1 text-[11px] text-text-muted">
              <li>数据必须是 JSON 数组格式</li>
              <li>INSERT 模式主键重复会报错</li>
              <li>大批量自动分批处理</li>
            </ul>
          </div>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" />
            导入完成
            {result.total && <span className="text-text-muted">— {result.total} 条记录</span>}
          </h3>
          <pre className="mt-2 max-h-60 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}