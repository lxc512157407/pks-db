import { useState, useEffect } from 'react'
import {
  CalendarClock, Plus, Trash2, Loader2, AlertTriangle, X, Clock, Play, Pencil,
} from 'lucide-react'
import { api } from '../lib/api'

interface ScheduleRule {
  rule_id: string
  name: string
  cron: string
  source: string
  format: string
  target_table: string
  write_mode: string
  enabled: boolean
  incremental?: boolean
  timestamp_field?: string | null
  last_sync_time?: string | null
  max_retries?: number
  retry_backoff_secs?: number
  notify_url?: string | null
  last_run_at?: string | null
  created_at: string
}

const CRON_PRESETS = [
  { label: '每分钟', cron: '* * * * *' },
  { label: '每小时', cron: '0 * * * *' },
  { label: '每天 00:00', cron: '0 0 * * *' },
  { label: '每天 02:00', cron: '0 2 * * *' },
  { label: '每 15 分钟', cron: '*/15 * * * *' },
  { label: '工作日 09:00', cron: '0 9 * * 1-5' },
]

export default function MigrationSchedules() {
  const [rules, setRules] = useState<ScheduleRule[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [showCreate, setShowCreate] = useState(false)
  const [busyId, setBusyId] = useState<string | null>(null)
  // 编辑态：null=新建；有值=编辑该规则
  const [editingRule, setEditingRule] = useState<ScheduleRule | null>(null)

  // 新建表单
  const [name, setName] = useState('')
  const [cron, setCron] = useState('0 2 * * *')
  const [source, setSource] = useState('')
  const [format, setFormat] = useState('csv')
  const [targetTable, setTargetTable] = useState('')
  const [writeMode, setWriteMode] = useState('overwrite')
  const [incremental, setIncremental] = useState(false)
  const [timestampField, setTimestampField] = useState('')
  const [maxRetries, setMaxRetries] = useState(0)
  const [retryBackoff, setRetryBackoff] = useState(60)
  const [notifyUrl, setNotifyUrl] = useState('')

  async function loadList() {
    setLoading(true)
    setError('')
    try {
      const resp = await api.scheduleList()
      setRules(resp.data?.schedules || [])
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    loadList()
  }, [])

  async function deleteRule(rule_id: string) {
    if (!confirm('确定删除此调度规则？')) return
    setError('')
    try {
      await api.scheduleDelete(rule_id)
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  // 启停切换：仅提交 enabled 字段（后端字段级合并）
  async function toggleEnabled(rule: ScheduleRule) {
    setBusyId(rule.rule_id)
    setError('')
    setNotice('')
    try {
      await api.scheduleUpdate(rule.rule_id, { enabled: !rule.enabled })
      await loadList()
    } catch (e: any) {
      setError(e.message)
    } finally {
      setBusyId(null)
    }
  }

  // 立即触发：不受 enabled / cron 限制，返回 task_id
  async function triggerRule(rule: ScheduleRule) {
    setBusyId(rule.rule_id)
    setError('')
    setNotice('')
    try {
      const resp = await api.scheduleTrigger(rule.rule_id)
      setNotice(`规则「${rule.name}」已触发，任务 ID：${resp.data?.task_id ?? '-'}`)
      await loadList()
    } catch (e: any) {
      setError(e.message)
    } finally {
      setBusyId(null)
    }
  }

  // 打开编辑弹窗：预填现有字段
  function openEdit(rule: ScheduleRule) {
    setEditingRule(rule)
    setName(rule.name)
    setCron(rule.cron)
    setSource(rule.source)
    setFormat(rule.format || 'csv')
    setTargetTable(rule.target_table)
    setWriteMode(rule.write_mode || 'overwrite')
    setIncremental(!!rule.incremental)
    setTimestampField(rule.timestamp_field || '')
    setMaxRetries(rule.max_retries ?? 0)
    setRetryBackoff(rule.retry_backoff_secs ?? 60)
    setNotifyUrl(rule.notify_url || '')
  }

  function closeForm() {
    setShowCreate(false)
    setEditingRule(null)
    setName('')
    setSource('')
    setTargetTable('')
    setCron('0 2 * * *')
    setIncremental(false)
    setTimestampField('')
    setMaxRetries(0)
    setRetryBackoff(60)
    setNotifyUrl('')
  }

  async function submitForm() {
    if (!name || !cron || !source || !targetTable) return
    setError('')
    try {
      if (editingRule) {
        await api.scheduleUpdate(editingRule.rule_id, {
          name,
          cron,
          source,
          format,
          target_table: targetTable,
          write_mode: writeMode,
          incremental,
          timestamp_field: incremental ? (timestampField || undefined) : null,
          max_retries: maxRetries,
          retry_backoff_secs: retryBackoff,
          notify_url: notifyUrl || null,
        })
      } else {
        await api.scheduleCreate({
          name,
          cron,
          source,
          format,
          target_table: targetTable,
          write_mode: writeMode,
          incremental,
          timestamp_field: timestampField || undefined,
          max_retries: maxRetries,
          retry_backoff_secs: retryBackoff,
          notify_url: notifyUrl || undefined,
        })
      }
      closeForm()
      await loadList()
    } catch (e: any) {
      setError(e.message)
    }
  }

  const counts = {
    total: rules.length,
    enabled: rules.filter((r) => r.enabled).length,
    disabled: rules.filter((r) => !r.enabled).length,
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <CalendarClock className="h-5 w-5 text-accent" /> 迁移调度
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
            onClick={() => { closeForm(); setShowCreate(true) }}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover"
          >
            <Plus className="h-3.5 w-3.5" /> 新建规则
          </button>
        </div>
      </div>

      <p className="text-xs text-text-muted">
        定时触发迁移任务。Cron 表达式为 5 字段（分 时 日 月 周），支持 <code className="rounded bg-bg-hover px-1">*</code>、
        <code className="rounded bg-bg-hover px-1">N</code>、
        <code className="rounded bg-bg-hover px-1">*/N</code>、
        <code className="rounded bg-bg-hover px-1">N-M</code>。
      </p>

      {error && (
        <div className="space-y-1 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            {error}
          </div>
          {error.includes('404') && (
            <p className="pl-6 text-xs text-text-muted">
              迁移调度 API 未编译进当前服务端（datafusion-integration feature 编译期门控）——
              需要定时迁移请启用 feature 重新构建。
            </p>
          )}
        </div>
      )}

      {notice && (
        <div className="flex items-center justify-between gap-2 rounded-xl border border-success/30 bg-success/5 p-3 text-sm text-success">
          <span>{notice}</span>
          <button onClick={() => setNotice('')} className="text-text-muted hover:text-text-primary">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* 概览 */}
      <div className="grid grid-cols-3 gap-4">
        {[
          { label: '总规则', value: counts.total, color: 'text-text-primary' },
          { label: '已启用', value: counts.enabled, color: 'text-success' },
          { label: '已禁用', value: counts.disabled, color: 'text-text-muted' },
        ].map((c) => (
          <div key={c.label} className="rounded-xl border border-border bg-bg-card p-4">
            <div className="text-[11px] text-text-muted">{c.label}</div>
            <div className={`mt-1 text-2xl font-semibold ${c.color}`}>{c.value}</div>
          </div>
        ))}
      </div>

      {/* 规则列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5">
        {rules.length === 0 ? (
          <div className="py-8 text-center text-xs text-text-muted">暂无调度规则</div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">名称</th>
                  <th className="py-2 text-left font-medium">Cron</th>
                  <th className="py-2 text-left font-medium">源 → 目标</th>
                  <th className="py-2 text-left font-medium">写入模式</th>
                  <th className="py-2 text-left font-medium">状态</th>
                  <th className="py-2 text-left font-medium">增量</th>
                  <th className="py-2 text-left font-medium">最后执行</th>
                  <th className="py-2 text-left font-medium">操作</th>
                </tr>
              </thead>
              <tbody>
                {rules.map((r) => (
                  <tr key={r.rule_id} className="border-b border-border/50">
                    <td className="py-2 text-text-primary">{r.name}</td>
                    <td className="py-2">
                      <code className="rounded bg-bg-hover px-1.5 py-0.5 font-mono text-[10px] text-accent">
                        {r.cron}
                      </code>
                    </td>
                    <td className="py-2 text-text-muted">
                      {r.source} → {r.target_table}
                      <span className="ml-1 text-[10px] text-text-muted">({r.format})</span>
                    </td>
                    <td className="py-2 text-text-secondary">{r.write_mode}</td>
                    <td className="py-2">
                      {r.enabled ? (
                        <span className="rounded bg-success/10 px-1.5 py-0.5 text-[10px] text-success">启用</span>
                      ) : (
                        <span className="rounded bg-bg-hover px-1.5 py-0.5 text-[10px] text-text-muted">禁用</span>
                      )}
                    </td>                    <td className="py-2 text-text-secondary">
                      {r.incremental ? (
                        <span className="text-[10px]">增量 <code className="rounded bg-bg-hover px-1">{r.timestamp_field || '-'}</code></span>
                      ) : (
                        <span className="text-[10px] text-text-muted">全量</span>
                      )}
                    </td>
                    <td className="py-2 text-text-muted text-[10px]">
                      {r.last_run_at ? new Date(r.last_run_at).toLocaleString() : '-'}
                    </td>
                    <td className="py-2">
                      <div className="flex items-center gap-0.5">
                        <button
                          onClick={() => toggleEnabled(r)}
                          disabled={busyId === r.rule_id}
                          title={r.enabled ? '禁用（暂停调度）' : '启用调度'}
                          className={`rounded p-1 hover:bg-bg-hover disabled:opacity-40 ${
                            r.enabled ? 'text-text-muted hover:text-warning' : 'text-success'
                          }`}
                        >
                          {busyId === r.rule_id ? (
                            <Loader2 className="h-3 w-3 animate-spin" />
                          ) : r.enabled ? (
                            <span className="block h-3 w-3 text-[10px] leading-3 font-bold">Ⅱ</span>
                          ) : (
                            <span className="block h-3 w-3 text-[10px] leading-3 font-bold">▶</span>
                          )}
                        </button>
                        <button
                          onClick={() => triggerRule(r)}
                          disabled={busyId === r.rule_id}
                          title="立即触发一次（不受 enabled/cron 限制）"
                          className="rounded p-1 text-text-muted hover:bg-accent/10 hover:text-accent disabled:opacity-40"
                        >
                          <Play className="h-3 w-3" />
                        </button>
                        <button
                          onClick={() => openEdit(r)}
                          title="编辑"
                          className="rounded p-1 text-text-muted hover:bg-bg-hover hover:text-text-primary"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          onClick={() => deleteRule(r.rule_id)}
                          title="删除"
                          className="rounded p-1 text-text-muted hover:bg-danger/5 hover:text-danger"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* 创建/编辑弹窗 */}
      {(showCreate || editingRule) && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50">
          <div className="w-[520px] rounded-xl border border-border bg-bg-card p-6 space-y-4">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-medium text-text-primary">
                {editingRule ? `编辑调度规则：${editingRule.name}` : '新建调度规则'}
              </h3>
              <button onClick={closeForm} className="text-text-muted hover:text-text-primary">
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="space-y-3">
              <div>
                <label className="text-xs text-text-secondary">规则名称 *</label>
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  placeholder="每日报表导入"
                />
              </div>

              <div>
                <label className="text-xs text-text-secondary">Cron 表达式 *</label>
                <div className="mt-1 flex items-center gap-2">
                  <Clock className="h-4 w-4 text-text-muted" />
                  <input
                    value={cron}
                    onChange={(e) => setCron(e.target.value)}
                    className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 font-mono text-sm focus:border-accent focus:outline-none"
                    placeholder="0 2 * * *"
                  />
                </div>
                <div className="mt-2 flex flex-wrap gap-1.5">
                  {CRON_PRESETS.map((p) => (
                    <button
                      key={p.cron}
                      onClick={() => setCron(p.cron)}
                      className={`rounded border px-2 py-0.5 text-[10px] ${
                        cron === p.cron
                          ? 'border-accent bg-accent-dim text-accent'
                          : 'border-border bg-bg-panel text-text-muted hover:bg-bg-hover'
                      }`}
                    >
                      {p.label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2">
                <div>
                  <label className="text-xs text-text-secondary">源文件路径 *</label>
                  <input
                    value={source}
                    onChange={(e) => setSource(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    placeholder="/data/report.csv"
                  />
                </div>
                <div>
                  <label className="text-xs text-text-secondary">格式</label>
                  <select
                    value={format}
                    onChange={(e) => setFormat(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  >
                    <option value="csv">CSV</option>
                    <option value="parquet">Parquet</option>
                    <option value="json">JSON</option>
                    <option value="xlsx">XLSX</option>
                  </select>
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2">
                <div>
                  <label className="text-xs text-text-secondary">目标表 *</label>
                  <input
                    value={targetTable}
                    onChange={(e) => setTargetTable(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    placeholder="report"
                  />
                </div>
                <div>
                  <label className="text-xs text-text-secondary">写入模式</label>
                  <select
                    value={writeMode}
                    onChange={(e) => setWriteMode(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  >
                    <option value="overwrite">Overwrite</option>
                    <option value="append">Append</option>
                    <option value="upsert">Upsert</option>
                  </select>
                </div>
              </div>

              {/* 增量同步 */}
              <div className="flex items-center gap-2">
                <input
                  id="incremental"
                  type="checkbox"
                  checked={incremental}
                  onChange={(e) => setIncremental(e.target.checked)}
                  className="h-3.5 w-3.5 rounded border-border accent-accent"
                />
                <label htmlFor="incremental" className="text-xs text-text-secondary">
                  增量同步（仅复制上次执行后变化的数据）
                </label>
              </div>

              {incremental && (
                <div>
                  <label className="text-xs text-text-secondary">时间戳字段</label>
                  <input
                    value={timestampField}
                    onChange={(e) => setTimestampField(e.target.value)}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    placeholder="updated_at"
                  />
                </div>
              )}

              {/* 失败重试 */}
              <div className="grid grid-cols-2 gap-2">
                <div>
                  <label className="text-xs text-text-secondary">最大重试次数</label>
                  <input
                    type="number"
                    min={0}
                    value={maxRetries}
                    onChange={(e) => setMaxRetries(Number(e.target.value))}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  />
                </div>
                <div>
                  <label className="text-xs text-text-secondary">重试退避（秒）</label>
                  <input
                    type="number"
                    min={0}
                    value={retryBackoff}
                    onChange={(e) => setRetryBackoff(Number(e.target.value))}
                    className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  />
                </div>
              </div>

              {/* 通知 */}
              <div>
                <label className="text-xs text-text-secondary">通知 Webhook URL（可选）</label>
                <input
                  value={notifyUrl}
                  onChange={(e) => setNotifyUrl(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  placeholder="https://hooks.example.com/notify"
                />
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={closeForm}
                className="rounded-lg border border-border px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover"
              >
                取消
              </button>
              <button
                onClick={submitForm}
                disabled={!name || !cron || !source || !targetTable}
                className="rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
              >
                {editingRule ? '保存' : '创建'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
