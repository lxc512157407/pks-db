import { useState } from 'react'
import { GitBranch, Play, Loader2, CheckCircle, XCircle, Layers } from 'lucide-react'
import { db } from '../lib/api'

const MODES = [
  { value: 'begin', label: 'BEGIN', desc: '开启事务', color: 'text-accent' },
  { value: 'commit', label: 'COMMIT', desc: '提交事务', color: 'text-success' },
  { value: 'rollback', label: 'ROLLBACK', desc: '回滚事务', color: 'text-danger' },
  { value: 'saga', label: 'SAGA', desc: '分布式 Saga', color: 'text-warning' },
  { value: 'pipeline', label: 'PIPELINE', desc: '管道批量', color: 'text-accent' },
] as const

export default function Transact() {
  const [mode, setMode] = useState<string>('begin')
  const [table, setTable] = useState('')
  const [jsonData, setJsonData] = useState('[{"name":"step1"},{"name":"step2"}]')
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function execute() {
    setBusy(true)
    setResult(null)
    setError('')
    try {
      let args: Record<string, any> = { mode }
      if (mode === 'saga' || mode === 'pipeline') {
        const steps = JSON.parse(jsonData)
        args.table = table
        args.data = steps
      }
      const resp = await db.dsqp('transact', args)
      setResult(resp)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <GitBranch className="h-5 w-5 text-accent" /> 事务管理
      </h1>

      {/* 模式选择 */}
      <div className="grid grid-cols-5 gap-3">
        {MODES.map((m) => (
          <button key={m.value} onClick={() => setMode(m.value)}
            className={`rounded-xl border p-4 text-center transition-colors ${
              mode === m.value
                ? 'border-accent bg-accent-dim'
                : 'border-border bg-bg-card hover:border-accent/50'
            }`}>
            <Layers className={`mx-auto mb-2 h-5 w-5 ${mode === m.value ? m.color : 'text-text-muted'}`} />
            <div className={`text-sm font-medium ${mode === m.value ? m.color : 'text-text-primary'}`}>{m.label}</div>
            <div className="text-[11px] text-text-muted">{m.desc}</div>
          </button>
        ))}
      </div>

      {/* Saga / Pipeline 参数 */}
      {(mode === 'saga' || mode === 'pipeline') && (
        <div className="space-y-3 rounded-xl border border-border bg-bg-card p-5">
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-text-secondary">目标表</label>
            <input value={table} onChange={(e) => setTable(e.target.value)} placeholder="表名"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none" />
          </div>
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-text-secondary">操作步骤 (JSON 数组)</label>
            <textarea value={jsonData} onChange={(e) => setJsonData(e.target.value)} rows={6}
              className="w-full rounded-lg border border-border bg-bg-panel p-3 font-mono text-xs focus:border-accent focus:outline-none" />
            <p className="text-[11px] text-text-muted">
              {mode === 'saga' ? 'Saga 模式：每个步骤独立提交，失败时自动补偿' : 'Pipeline 模式：所有步骤顺序执行，原子性保证'}
            </p>
          </div>
        </div>
      )}

      {/* Begin / Commit / Rollback 说明 */}
      {(mode === 'begin' || mode === 'commit' || mode === 'rollback') && (
        <div className="rounded-xl border border-border bg-bg-card p-5">
          <div className="flex items-center gap-2 text-sm text-text-secondary">
            {mode === 'begin' && <><Play className="h-4 w-4 text-accent" /> 开启一个新事务，后续操作在提交前可回滚</>}
            {mode === 'commit' && <><CheckCircle className="h-4 w-4 text-success" /> 提交当前事务，所有变更持久化</>}
            {mode === 'rollback' && <><XCircle className="h-4 w-4 text-danger" /> 回滚当前事务，撤销所有未提交变更</>}
          </div>
        </div>
      )}

      {/* 执行 */}
      <div className="flex gap-3">
        <button onClick={execute} disabled={busy || (mode === 'saga' || mode === 'pipeline') && !table}
          className="flex items-center gap-1.5 rounded-lg bg-accent px-5 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
          {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
          执行 {mode.toUpperCase()}
        </button>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-border bg-bg-card p-4">
          <pre className="max-h-60 overflow-auto font-mono text-xs text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
        </div>
      )}
    </div>
  )
}