import { useState } from 'react'
import { HardDrive, Download, Upload, Loader2, CheckCircle, AlertTriangle } from 'lucide-react'
import { db } from '../lib/api'

export default function BackupRestore() {
  const [backupPath, setBackupPath] = useState('pks_backup.bak')
  const [restorePath, setRestorePath] = useState('pks_backup.bak')
  const [busy, setBusy] = useState('')
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')

  async function doBackup() {
    if (!backupPath.trim()) return
    setBusy('backup')
    setResult(null)
    setError('')
    try {
      const resp = await db.admin('backup', backupPath.trim())
      setResult({ type: 'backup', ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy('') }
  }

  async function doRestore() {
    if (!restorePath.trim()) return
    setBusy('restore')
    setResult(null)
    setError('')
    try {
      const resp = await db.admin('restore', restorePath.trim())
      setResult({ type: 'restore', ...resp })
    } catch (e: any) { setError(e.message) }
    finally { setBusy('') }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <HardDrive className="h-5 w-5 text-accent" /> 备份与恢复
      </h1>

      <div className="grid grid-cols-2 gap-4">
        {/* 备份 */}
        <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Download className="h-4 w-4 text-accent" /> 备份
          </h2>
          <p className="text-xs text-text-muted">将当前数据库状态保存到文件</p>
          <div className="flex gap-2">
            <input value={backupPath} onChange={(e) => setBackupPath(e.target.value)}
              className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm font-mono focus:border-accent focus:outline-none" />
            <button onClick={doBackup} disabled={busy === 'backup'}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {busy === 'backup' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Download className="h-3.5 w-3.5" />}
              备份
            </button>
          </div>
        </div>

        {/* 恢复 */}
        <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
          <div className="flex items-center gap-2">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <Upload className="h-4 w-4 text-warning" /> 恢复
            </h2>
            <AlertTriangle className="h-3.5 w-3.5 text-warning" />
          </div>
          <p className="text-xs text-text-muted">从备份文件恢复数据库（会覆盖当前数据）</p>
          <div className="flex gap-2">
            <input value={restorePath} onChange={(e) => setRestorePath(e.target.value)}
              className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm font-mono focus:border-accent focus:outline-none" />
            <button onClick={doRestore} disabled={busy === 'restore'}
              className="flex items-center gap-1.5 rounded-lg bg-warning px-4 py-2 text-xs text-white hover:bg-warning/80 disabled:opacity-40">
              {busy === 'restore' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Upload className="h-3.5 w-3.5" />}
              恢复
            </button>
          </div>
        </div>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}
      {result && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" /> 操作完成
          </h3>
          <pre className="mt-2 max-h-60 overflow-auto rounded-lg bg-bg-base p-3 font-mono text-xs text-text-secondary">
            {JSON.stringify(result, null, 2)}
          </pre>
        </div>
      )}
    </div>
  )
}