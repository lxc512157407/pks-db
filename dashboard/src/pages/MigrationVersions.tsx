import { useState, useEffect } from 'react'
import { ShieldCheck, RefreshCw, ChevronRight, FileText, RotateCcw, Loader2 } from 'lucide-react'
import { api } from '../lib/api'

interface MigrationVersion {
  version_id: string
  task_id: string
  target_table: string
  source: string
  write_mode: string
  rows_processed: number
  rows_skipped: number
  created_at: string
  rollback_script?: string | null
  note?: string | null
}

export default function MigrationVersions() {
  const [versions, setVersions] = useState<MigrationVersion[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [targetTable, setTargetTable] = useState('')
  const [selected, setSelected] = useState<MigrationVersion | null>(null)
  const [rollingBack, setRollingBack] = useState(false)
  const [rollbackMsg, setRollbackMsg] = useState('')
  const [confirmRollback, setConfirmRollback] = useState(false)

  async function loadList() {
    if (!targetTable) {
      setVersions([])
      return
    }
    setLoading(true)
    setError('')
    try {
      const resp = await api.versionsList(targetTable)
      setVersions(resp.data?.versions || [])
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    if (targetTable) loadList()
  }, [targetTable])

  async function doRollback() {
    if (!selected) return
    setRollingBack(true)
    setRollbackMsg('')
    setConfirmRollback(false)
    try {
      const resp = await api.versionRollback(selected.version_id)
      const r = resp.data
      setRollbackMsg(r?.message || '回滚完成')
    } catch (e: any) {
      setRollbackMsg(e.message)
    } finally {
      setRollingBack(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <ShieldCheck className="h-5 w-5 text-accent" /> 迁移版本
        </h1>
      </div>

      <p className="text-xs text-text-muted">
        查看迁移历史版本，支持按表筛选版本记录与回滚脚本。
      </p>

      {error && (
        <div className="flex items-center gap-2 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          {error}
        </div>
      )}

      {/* 筛选 */}
      <div className="flex items-center gap-2">
        <input
          value={targetTable}
          onChange={(e) => setTargetTable(e.target.value)}
          className="w-64 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
          placeholder="输入目标表名筛选版本"
        />
        <button
          onClick={loadList}
          disabled={loading || !targetTable}
          className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
        >
          {loading ? <RefreshCw className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
          刷新
        </button>
      </div>

      {/* 版本列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        {!targetTable ? (
          <div className="py-8 text-center text-xs text-text-muted">请输入目标表名查看版本</div>
        ) : versions.length === 0 ? (
          <div className="py-8 text-center text-xs text-text-muted">暂无版本记录</div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">版本 ID</th>
                  <th className="py-2 text-left font-medium">任务 ID</th>
                  <th className="py-2 text-left font-medium">源</th>
                  <th className="py-2 text-left font-medium">写入模式</th>
                  <th className="py-2 text-left font-medium">行数</th>
                  <th className="py-2 text-left font-medium">跳过</th>
                  <th className="py-2 text-left font-medium">时间</th>
                  <th className="py-2 text-left font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {versions.map((v) => (
                  <tr
                    key={v.version_id}
                    className={`cursor-pointer border-b border-border/50 hover:bg-bg-hover ${
                      selected?.version_id === v.version_id ? 'bg-accent-dim' : ''
                    }`}
                    onClick={() => setSelected(v)}
                  >
                    <td className="py-2 font-mono text-accent">{v.version_id}</td>
                    <td className="py-2 font-mono text-text-muted">{v.task_id.slice(0, 20)}…</td>
                    <td className="py-2 text-text-secondary" title={v.source}>{v.source.slice(0, 40)}…</td>
                    <td className="py-2 text-text-secondary">{v.write_mode}</td>
                    <td className="py-2 text-text-primary">{v.rows_processed.toLocaleString()}</td>
                    <td className="py-2 text-text-muted">{v.rows_skipped.toLocaleString()}</td>
                    <td className="py-2 text-text-muted text-[10px]">{new Date(v.created_at).toLocaleString()}</td>
                    <td className="py-2">
                      <ChevronRight className="h-3.5 w-3.5 text-text-muted" />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 详情面板 */}
      {selected && (
        <div className="rounded-xl border border-border bg-bg-card p-5">
          <h3 className="mb-3 flex items-center gap-2 text-sm font-medium text-text-primary">
            <FileText className="h-4 w-4 text-accent" /> 版本详情
          </h3>
          <div className="grid grid-cols-2 gap-3 text-xs">
            <div>
              <div className="text-text-muted">版本 ID</div>
              <div className="mt-0.5 font-mono text-text-primary">{selected.version_id}</div>
            </div>
            <div>
              <div className="text-text-muted">任务 ID</div>
              <div className="mt-0.5 font-mono text-text-primary">{selected.task_id}</div>
            </div>
            <div>
              <div className="text-text-muted">目标表</div>
              <div className="mt-0.5 text-text-primary">{selected.target_table}</div>
            </div>
            <div>
              <div className="text-text-muted">源路径</div>
              <div className="mt-0.5 text-text-secondary" title={selected.source}>{selected.source}</div>
            </div>
            <div>
              <div className="text-text-muted">写入模式</div>
              <div className="mt-0.5 text-text-secondary">{selected.write_mode}</div>
            </div>
            <div>
              <div className="text-text-muted">处理行数</div>
              <div className="mt-0.5 text-text-primary">{selected.rows_processed.toLocaleString()}</div>
            </div>
            <div>
              <div className="text-text-muted">跳过行数</div>
              <div className="mt-0.5 text-text-muted">{selected.rows_skipped.toLocaleString()}</div>
            </div>
            <div>
              <div className="text-text-muted">创建时间</div>
              <div className="mt-0.5 text-text-secondary">{selected.created_at}</div>
            </div>
            <div className="col-span-2">
              <div className="text-text-muted">回滚脚本</div>
              <div className="mt-0.5 rounded bg-bg-panel p-2 font-mono text-[10px] text-text-secondary">
                {selected.rollback_script || '（无）'}
              </div>
            </div>
            <div className="col-span-2">
              <div className="text-text-muted">备注</div>
              <div className="mt-0.5 text-text-secondary">{selected.note || '（无）'}</div>
            </div>
          </div>

          {/* 回滚操作 */}
          <div className="mt-4 border-t border-border pt-4">
            {!selected.rollback_script ? (
              <div className="flex items-center gap-2 text-xs text-text-muted">
                <RotateCcw className="h-3.5 w-3.5" />
                该版本无回滚脚本，无法回滚
              </div>
            ) : confirmRollback ? (
              <div className="space-y-2">
                <div className="text-xs text-danger">
                  确认回滚版本 {selected.version_id}？这将执行回滚脚本，删除该版本导入的数据，操作不可撤销。
                </div>
                <div className="flex gap-2">
                  <button
                    onClick={doRollback}
                    disabled={rollingBack}
                    className="flex items-center gap-1.5 rounded-lg bg-danger px-3 py-1.5 text-xs text-white hover:opacity-90 disabled:opacity-40"
                  >
                    {rollingBack ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RotateCcw className="h-3.5 w-3.5" />}
                    确认回滚
                  </button>
                  <button
                    onClick={() => setConfirmRollback(false)}
                    disabled={rollingBack}
                    className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
                  >
                    取消
                  </button>
                </div>
              </div>
            ) : (
              <button
                onClick={() => setConfirmRollback(true)}
                disabled={rollingBack}
                className="flex items-center gap-1.5 rounded-lg border border-danger/30 bg-danger/5 px-3 py-1.5 text-xs text-danger hover:bg-danger/10 disabled:opacity-40"
              >
                {rollingBack ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RotateCcw className="h-3.5 w-3.5" />}
                回滚此版本
              </button>
            )}
            {rollbackMsg && (
              <div className="mt-2 text-xs text-text-secondary">{rollbackMsg}</div>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
