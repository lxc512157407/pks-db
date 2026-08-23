import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Plus, Play, Pause, Trash2, Loader2, Clock, AlertTriangle, X } from 'lucide-react'
import { api } from '../lib/api'

type TaskStatus = 'pending' | 'running' | 'paused' | 'completed' | 'failed' | 'cancelled'

interface MigrationTaskDto {
  task_id: string
  name: string
  source: string
  target: string
  write_mode: string
  condition: string
  status: TaskStatus
  rows_processed: number
  total_rows: number
  rows_skipped: number
  last_offset: number
  batch_size: number
  // §十 性能调优字段（旧记录可能缺失，故 optional）
  parallelism?: number
  buffer_mb?: number
  memory_limit_mb?: number
  index_strategy?: string
  enable_compression?: boolean
  enable_vectorized_write?: boolean
  enable_encryption?: boolean
  enable_checksum?: boolean
  created_at: string
  started_at?: string
  completed_at?: string
  error_message?: string
}

const STATUS_CONFIG: Record<TaskStatus, { bg: string; text: string; label: string }> = {
  pending: { bg: 'bg-text-muted/10', text: 'text-text-muted', label: '待执行' },
  running: { bg: 'bg-success/10', text: 'text-success', label: '运行中' },
  paused: { bg: 'bg-warning/10', text: 'text-warning', label: '已暂停' },
  completed: { bg: 'bg-success/10', text: 'text-success', label: '已完成' },
  failed: { bg: 'bg-danger/10', text: 'text-danger', label: '失败' },
  cancelled: { bg: 'bg-danger/10', text: 'text-danger', label: '已取消' },
}

export default function MigrationTasks() {
  // 服务端状态 useQuery 化（plan31 3.3）：任务列表缓存回放；10s 轮询跟踪运行中任务
  const tasksQuery = useQuery({
    queryKey: ['migration-tasks'],
    queryFn: () => api.taskList().then((r) => (r.data?.tasks || []) as MigrationTaskDto[]),
    refetchInterval: 10_000,
  })
  const tasks = tasksQuery.data || []
  const loading = tasksQuery.isPending
  const [error, setError] = useState('')
  const [showCreate, setShowCreate] = useState(false)
  const [name, setName] = useState('')
  const [source, setSource] = useState('')
  const [target, setTarget] = useState('')
  const [writeMode, setWriteMode] = useState('append')
  const [condition, setCondition] = useState('1=1')
  const [batchSize, setBatchSize] = useState(10000)

  function loadList() {
    tasksQuery.refetch()
  }

  async function createTask() {
    if (!name || !source || !target) return
    setError('')
    try {
      await api.taskCreate({ name, source, target, write_mode: writeMode, condition, batch_size: batchSize })
      setShowCreate(false)
      setName('')
      setSource('')
      setTarget('')
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function updateStatus(task_id: string, action: string) {
    setError('')
    try {
      await api.taskStatus(task_id, action)
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  async function deleteTask(task_id: string) {
    if (!confirm('确定删除此任务？（仅终态任务可删除）')) return
    setError('')
    try {
      await api.taskDelete(task_id)
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  function progressPct(t: MigrationTaskDto) {
    if (t.total_rows <= 0) return 0
    return Math.min(100, Math.round((t.rows_processed / t.total_rows) * 100))
  }

  const counts = {
    total: tasks.length,
    running: tasks.filter((t) => t.status === 'running').length,
    completed: tasks.filter((t) => t.status === 'completed').length,
    failed: tasks.filter((t) => t.status === 'failed' || t.status === 'cancelled').length,
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Clock className="h-5 w-5 text-accent" /> 迁移任务管理
        </h1>
        <div className="flex gap-2">
          <button
            onClick={loadList}
            disabled={loading}
            className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
          >
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
            刷新
          </button>
          <button
            onClick={() => setShowCreate(true)}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover"
          >
            <Plus className="h-3.5 w-3.5" /> 新建任务
          </button>
        </div>
      </div>

      {error && (
        <div className="space-y-1 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            {error}
          </div>
          {error.includes('404') && (
            <p className="pl-6 text-xs text-text-muted">
              迁移任务 API 未编译进当前服务端（datafusion-integration feature 编译期门控）——
              需要数据迁移请启用 feature 重新构建。
            </p>
          )}
        </div>
      )}

      {/* 概览卡片 */}
      <div className="grid grid-cols-4 gap-4">
        {[
          { label: '总任务', value: counts.total, color: 'text-text-primary' },
          { label: '运行中', value: counts.running, color: 'text-success' },
          { label: '已完成', value: counts.completed, color: 'text-success' },
          { label: '失败/取消', value: counts.failed, color: 'text-danger' },
        ].map((c) => (
          <div key={c.label} className="rounded-xl border border-border bg-bg-card p-4">
            <div className="text-[11px] text-text-muted">{c.label}</div>
            <div className={`mt-1 text-2xl font-semibold ${c.color}`}>{c.value}</div>
          </div>
        ))}
      </div>

      {/* 任务列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        {tasks.length === 0 ? (
          <div className="py-8 text-center text-xs text-text-muted">暂无迁移任务</div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">任务名称</th>
                  <th className="py-2 text-left font-medium">源 → 目标</th>
                  <th className="py-2 text-left font-medium">状态</th>
                  <th className="py-2 text-left font-medium">进度</th>
                  <th className="py-2 text-left font-medium">创建时间</th>
                  <th className="py-2 text-left font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {tasks.map((t) => {
                  const s = STATUS_CONFIG[t.status]
                  return (
                    <tr key={t.task_id} className="border-b border-border/50">
                      <td className="py-2 text-text-primary">{t.name}</td>
                      <td className="py-2 text-text-muted">
                        {t.source} → {t.target}
                      </td>
                      <td className="py-2">
                        <span className={`rounded px-1.5 py-0.5 text-[10px] ${s.bg} ${s.text}`}>
                          {s.label}
                        </span>
                      </td>
                      <td className="py-2">
                        <div className="flex items-center gap-1.5">
                          <div className="h-1.5 w-16 rounded-full bg-bg-hover">
                            <div
                              className="h-1.5 rounded-full bg-accent"
                              style={{ width: `${progressPct(t)}%` }}
                            />
                          </div>
                          <span className="text-[10px] text-text-muted">
                            {t.rows_processed.toLocaleString()}/{t.total_rows > 0 ? t.total_rows.toLocaleString() : '?'}
                          </span>
                        </div>
                        {t.rows_skipped > 0 && (
                          <div className="text-[10px] text-warning">跳过 {t.rows_skipped} 行</div>
                        )}
                        {t.error_message && (
                          <div className="text-[10px] text-danger truncate max-w-[200px]" title={t.error_message}>
                            {t.error_message}
                          </div>
                        )}
                      </td>
                      <td className="py-2 text-text-muted text-[10px]">
                        {new Date(t.created_at).toLocaleString()}
                      </td>
                      <td className="py-2">
                        <div className="flex gap-1">
                          {t.status === 'pending' && (
                            <button
                              onClick={() => updateStatus(t.task_id, 'start')}
                              title="启动"
                              className="rounded p-1 text-success hover:bg-success/5"
                            >
                              <Play className="h-3 w-3" />
                            </button>
                          )}
                          {t.status === 'running' && (
                            <button
                              onClick={() => updateStatus(t.task_id, 'pause')}
                              title="暂停"
                              className="rounded p-1 text-warning hover:bg-warning/5"
                            >
                              <Pause className="h-3 w-3" />
                            </button>
                          )}
                          {t.status === 'paused' && (
                            <button
                              onClick={() => updateStatus(t.task_id, 'resume')}
                              title="恢复"
                              className="rounded p-1 text-success hover:bg-success/5"
                            >
                              <Play className="h-3 w-3" />
                            </button>
                          )}
                          {!['completed', 'cancelled'].includes(t.status) && (
                            <button
                              onClick={() => updateStatus(t.task_id, 'cancel')}
                              title="取消"
                              className="rounded p-1 text-danger hover:bg-danger/5"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          )}
                          {['completed', 'failed', 'cancelled'].includes(t.status) && (
                            <button
                              onClick={() => deleteTask(t.task_id)}
                              title="删除"
                              className="rounded p-1 text-text-muted hover:bg-danger/5 hover:text-danger"
                            >
                              <Trash2 className="h-3 w-3" />
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 创建弹窗 */}
      {showCreate && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50">
          <div className="w-[480px] rounded-xl border border-border bg-bg-card p-6 space-y-4">
            <h3 className="text-sm font-medium text-text-primary">新建迁移任务</h3>
            <div className="space-y-2">
              <div>
                <label className="text-xs text-text-secondary">任务名称 *</label>
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  placeholder="orders迁移"
                />
              </div>
              <div className="grid grid-cols-2 gap-2">
                <div>
                  <label className="text-xs text-text-secondary">源 *</label>
                  <input
                    value={source}
                    onChange={(e) => setSource(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    placeholder="pg_orders"
                  />
                </div>
                <div>
                  <label className="text-xs text-text-secondary">目标 *</label>
                  <input
                    value={target}
                    onChange={(e) => setTarget(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    placeholder="orders"
                  />
                </div>
              </div>
              <div className="grid grid-cols-2 gap-2">
                <div>
                  <label className="text-xs text-text-secondary">写入模式</label>
                  <select
                    value={writeMode}
                    onChange={(e) => setWriteMode(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  >
                    <option value="append">Append</option>
                    <option value="overwrite">Overwrite</option>
                    <option value="upsert">Upsert</option>
                  </select>
                </div>
                <div>
                  <label className="text-xs text-text-secondary">批次大小</label>
                  <input
                    type="number"
                    value={batchSize}
                    onChange={(e) => setBatchSize(Number(e.target.value))}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  />
                </div>
              </div>
              <div>
                <label className="text-xs text-text-secondary">WHERE 条件</label>
                <input
                  value={condition}
                  onChange={(e) => setCondition(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  placeholder="1=1（全量）"
                />
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setShowCreate(false)}
                className="rounded-lg border border-border px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover"
              >
                取消
              </button>
              <button
                onClick={createTask}
                disabled={!name || !source || !target}
                className="rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
              >
                创建
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
