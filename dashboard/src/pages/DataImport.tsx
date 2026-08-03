import { useState } from 'react'
import {
  Upload, Loader2, CheckCircle, AlertTriangle, FileText, Eye, ArrowRight,
  Save, BookMarked, Trash2, History, GripVertical, X, Download, Zap, ArrowUpRight,
  Pause, Play, Square,
} from 'lucide-react'
import { Link } from 'react-router-dom'
import { api, type PreviewResponse, type ImportStats, type MappingTemplateDto, type FieldMappingDto } from '../lib/api'

// 转换规则可选项（与后端 TransformRule 对应）
const TRANSFORM_OPTIONS = [
  { value: 'Direct', label: '直接映射' },
  { value: 'ToString', label: '转字符串' },
  { value: 'ParseInt', label: '解析整数' },
  { value: 'ParseFloat', label: '解析浮点' },
  { value: 'ToMillis', label: '时间→毫秒' },
  { value: 'EnumToString', label: '枚举→字符串' },
]

export default function DataImport() {
  const [filePath, setFilePath] = useState('')
  const [format, setFormat] = useState('csv')
  const [targetTable, setTargetTable] = useState('')
  const [writeMode, setWriteMode] = useState<'overwrite' | 'append' | 'upsert'>('overwrite')
  // 源模式：文件 / 数据库直连
  const [sourceMode, setSourceMode] = useState<'file' | 'database'>('file')
  // 数据库直连表单
  const [dbType, setDbType] = useState('postgresql')
  const [dbHost, setDbHost] = useState('')
  const [dbPort, setDbPort] = useState(5432)
  const [dbUser, setDbUser] = useState('')
  const [dbPassword, setDbPassword] = useState('')
  const [dbDatabase, setDbDatabase] = useState('')
  const [dbTable, setDbTable] = useState('')
  // 方向：导入到 PKS / 从 PKS 导出
  const [direction, setDirection] = useState<'import' | 'export'>('import')
  // 导出表单
  const [exportTable, setExportTable] = useState('')
  const [exportFormat, setExportFormat] = useState('csv')
  const [exportLimit, setExportLimit] = useState(100000)
  const [exporting, setExporting] = useState(false)
  const [previewing, setPreviewing] = useState(false)
  const [importing, setImporting] = useState(false)
  const [asyncImporting, setAsyncImporting] = useState(false)
  const [asyncTaskId, setAsyncTaskId] = useState('')
  const [uploading, setUploading] = useState(false)
  const [uploadProgress, setUploadProgress] = useState('')
  const [importProgress, setImportProgress] = useState<{ processed: number; total: number; skipped: number } | null>(null)
  const [pollingTaskId, setPollingTaskId] = useState('')
  const [preview, setPreview] = useState<PreviewResponse | null>(null)
  const [stats, setStats] = useState<ImportStats | null>(null)
  const [error, setError] = useState('')

  // 可编辑映射（用户可拖拽/修改/删除）
  const [editableMappings, setEditableMappings] = useState<FieldMappingDto[]>([])
  const [dragIndex, setDragIndex] = useState<number | null>(null)
  // 风险二次确认弹窗
  const [showRiskModal, setShowRiskModal] = useState(false)
  const [acknowledgedRisks, setAcknowledgedRisks] = useState(false)

  // 模板管理状态
  const [templates, setTemplates] = useState<MappingTemplateDto[]>([])
  const [templatesLoaded, setTemplatesLoaded] = useState(false)
  const [templateName, setTemplateName] = useState('')
  const [savingTemplate, setSavingTemplate] = useState(false)
  const [templateError, setTemplateError] = useState('')

  async function loadTemplates() {
    try {
      const resp = await api.templateList()
      setTemplates(resp.data.templates || [])
    } catch (e: any) {
      setTemplateError(e.message)
    } finally {
      setTemplatesLoaded(true)
    }
  }

  async function saveAsTemplate() {
    if (!preview || !templateName.trim()) return
    setSavingTemplate(true)
    setTemplateError('')
    try {
      await api.templateSave({
        name: templateName.trim(),
        source_type: format.toUpperCase(),
        target_table: targetTable || 'imported_table',
        mappings: editableMappings.length > 0 ? editableMappings : preview.mappings,
        use_count: 0,
        last_used: undefined,
      })
      setTemplateName('')
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    } finally {
      setSavingTemplate(false)
    }
  }

  async function loadTemplate(name: string) {
    setTemplateError('')
    try {
      const resp = await api.templateLoad(name)
      const tpl = resp.data
      if (!preview) {
        setTemplateError('请先预览文件，再套用模板映射规则')
        return
      }
      setEditableMappings(tpl.mappings)
      setPreview({ ...preview, mappings: tpl.mappings })
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  // ===== 浏览器文件上传（Plan2：用户可从本地上传文件到服务器 /tmp）=====

  async function handleFileUpload(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0]
    if (!file) return
    setUploading(true)
    setUploadProgress('')
    setError('')
    try {
      const fmt = file.name.split('.').pop()?.toLowerCase() || format
      const resp = await api.importUpload(file, fmt)
      const path: string = resp.data?.path || ''
      if (path) {
        setFilePath(path)
        setFormat(fmt)
      }
    } catch (e: any) {
      setError(e.message)
    } finally {
      setUploading(false)
      // 重置 input 以便重复选择同一文件
      e.target.value = ''
    }
  }

  // ===== 异步导入进度轮询（Plan3 §5：实时进度条 + 暂停/取消）=====

  async function pollTask(task_id: string) {
    try {
      const resp = await api.taskDetail(task_id)
      const t = resp.data?.task
      if (!t) return
      setImportProgress({
        processed: t.rows_processed || 0,
        total: t.total_rows || 0,
        skipped: t.rows_skipped || 0,
      })
      const terminal = ['completed', 'failed', 'cancelled'].includes(t.status)
      if (terminal) {
        setPollingTaskId('')
        if (t.status === 'failed') setError(t.error_message || '导入失败')
        else if (t.status === 'completed') {
          setStats({
            rows_copied: t.rows_processed,
            rows_skipped: t.rows_skipped,
            elapsed_secs: 0,
            rows_in_source: t.total_rows,
          } as any)
        }
      } else {
        setTimeout(() => pollTask(task_id), 1500)
      }
    } catch (e: any) {
      // 轮询失败不中断，静默重试
      setTimeout(() => pollTask(task_id), 3000)
    }
  }

  function startPolling(task_id: string) {
    setPollingTaskId(task_id)
    setImportProgress(null)
    setTimeout(() => pollTask(task_id), 500)
  }

  async function pauseImport() {
    if (!pollingTaskId) return
    await api.taskStatus(pollingTaskId, 'pause')
  }

  async function cancelImport() {
    if (!pollingTaskId) return
    if (!confirm('确定取消当前导入任务？')) return
    await api.taskStatus(pollingTaskId, 'cancel')
  }

  // ===== 可编辑映射操作 =====

  function updateMappingField(i: number, field: keyof FieldMappingDto, value: string) {
    setEditableMappings((prev) =>
      prev.map((m, idx) => (idx === i ? { ...m, [field]: value } : m)),
    )
  }

  function removeMapping(i: number) {
    setEditableMappings((prev) => prev.filter((_, idx) => idx !== i))
  }

  function resetMappings() {
    if (!preview) return
    setEditableMappings(preview.mappings.map((m) => ({ ...m })))
  }

  // HTML5 拖拽排序
  function onDragStart(i: number) {
    setDragIndex(i)
  }
  function onDragOver(e: React.DragEvent, i: number) {
    e.preventDefault()
  }
  function onDrop(targetIdx: number) {
    if (dragIndex === null || dragIndex === targetIdx) {
      setDragIndex(null)
      return
    }
    setEditableMappings((prev) => {
      const next = [...prev]
      const [moved] = next.splice(dragIndex, 1)
      next.splice(targetIdx, 0, moved)
      return next
    })
    setDragIndex(null)
  }

  // 当前展示的映射（编辑后有值用编辑的，否则用原始）
  const displayMappings = editableMappings.length > 0 ? editableMappings : (preview?.mappings || [])

  async function useTemplate(name: string) {
    setTemplateError('')
    try {
      await api.templateUse(name)
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  async function deleteTemplate(name: string) {
    setTemplateError('')
    try {
      await api.templateDelete(name)
      await loadTemplates()
    } catch (e: any) {
      setTemplateError(e.message)
    }
  }

  async function doExport() {
    if (!exportTable.trim()) return
    setExporting(true)
    setError('')
    try {
      await api.exportTable(exportTable.trim(), exportFormat, exportLimit)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setExporting(false)
    }
  }

  async function doPreview() {
    setPreviewing(true)
    setPreview(null)
    setError('')
    setEditableMappings([])
    setAcknowledgedRisks(false)
    try {
      const payload: any = { target_table: targetTable || 'imported_table' }
      if (sourceMode === 'database') {
        payload.source = {
          type: 'database',
          db_type: dbType,
          host: dbHost,
          port: dbPort,
          user: dbUser,
          password: dbPassword,
          database: dbDatabase,
          table: dbTable,
        }
      } else {
        payload.file_path = filePath
        payload.format = format
      }
      const resp = await api.importPreview(payload)
      setPreview(resp.data)
      // 初始化可编辑映射（深拷贝）
      setEditableMappings(resp.data.mappings.map((m: any) => ({ ...m })))
    } catch (e: any) {
      setError(e.message)
    } finally {
      setPreviewing(false)
    }
  }

  async function doImport() {
    // 风险二次确认
    const currentMappings = editableMappings.length > 0 ? editableMappings : (preview?.mappings || [])
    const hasRisks = currentMappings.some((m: any) => m.risk)
    if (hasRisks && !acknowledgedRisks) {
      setShowRiskModal(true)
      return
    }

    setImporting(true)
    setStats(null)
    setError('')
    try {
      const payload: any = {
        target_table: targetTable,
        write_mode: writeMode,
        mappings: currentMappings,
      }
      if (sourceMode === 'database') {
        payload.source = {
          type: 'database',
          db_type: dbType,
          host: dbHost,
          port: dbPort,
          user: dbUser,
          password: dbPassword,
          database: dbDatabase,
          table: dbTable,
        }
      } else {
        payload.file_path = filePath
        payload.format = format
      }
      const resp = await api.importExecute(payload)
      // 新版后端返回 task_id（后台异步执行），旧版直接返回 stats
      const task_id = resp.data?.task_id
      if (task_id) {
        startPolling(task_id)
      } else if (resp.data?.rows_copied !== undefined) {
        setStats(resp.data)
      }
    } catch (e: any) {
      setError(e.message)
    } finally {
      setImporting(false)
    }
  }

  // 异步后台导入（Plan3 五）：不经过映射预览，直接 spawn 后台任务，立即返回 task_id
  // 适合大文件批量导入，进度在「迁移任务」页面查看
  async function doAsyncImport() {
    if (!filePath && !uploading) return // 必须先有文件路径或正在上传
    setAsyncImporting(true)
    setAsyncTaskId('')
    setError('')
    try {
      const resp = await api.migrationExecute({
        file_path: filePath,
        format,
        target_table: targetTable,
        write_mode: writeMode,
      })
      const tid = resp.data?.task_id || ''
      setAsyncTaskId(tid)
      if (tid) startPolling(tid)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setAsyncImporting(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Upload className="h-5 w-5 text-accent" /> 数据迁移
      </h1>
      <p className="text-xs text-text-muted">
        支持 CSV / Parquet / JSON / Excel 文件的一次性导入。字段映射自动推断，类型转换智能处理。
      </p>

      {/* 方向切换 */}
      <div className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel p-1">
        <button
          onClick={() => setDirection('import')}
          className={`flex-1 rounded-md px-3 py-1.5 text-xs transition-colors ${
            direction === 'import'
              ? 'bg-accent text-white'
              : 'text-text-secondary hover:text-text-primary'
          }`}
        >
          <Upload className="mr-1 h-3.5 w-3.5 inline" /> 导入到 PKS
        </button>
        <button
          onClick={() => setDirection('export')}
          className={`flex-1 rounded-md px-3 py-1.5 text-xs transition-colors ${
            direction === 'export'
              ? 'bg-accent text-white'
              : 'text-text-secondary hover:text-text-primary'
          }`}
        >
          <Download className="mr-1 h-3.5 w-3.5 inline" /> 从 PKS 导出
        </button>
      </div>

      {/* 导出面板（从 PKS 导出） */}
      {direction === 'export' && (
        <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <Download className="h-4 w-4 text-accent" /> 从 PKS-DB 导出数据
          </h2>
          <p className="text-[11px] text-text-muted">
            导出 PKS-DB 表数据为 CSV / Excel / Parquet / JSON 格式。
          </p>

          <div className="space-y-1">
            <label className="text-xs text-text-secondary">表名 *</label>
            <input
              value={exportTable}
              onChange={(e) => setExportTable(e.target.value)}
              placeholder="orders"
              className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
            />
          </div>

          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">格式</label>
              <select
                value={exportFormat}
                onChange={(e) => setExportFormat(e.target.value)}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              >
                <option value="csv">CSV</option>
                <option value="xlsx">Excel (.xlsx)</option>
                <option value="json">JSON</option>
                <option value="parquet">Parquet (Arrow IPC)</option>
              </select>
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">行数上限</label>
              <input
                type="number"
                value={exportLimit}
                onChange={(e) => setExportLimit(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
          </div>

          <button
            onClick={doExport}
            disabled={exporting || !exportTable}
            className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            {exporting ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Download className="h-3.5 w-3.5" />
            )}
            导出数据
          </button>
        </div>
      )}

      {/* 导入配置区（导入到 PKS） */}
      {direction === 'import' && (
      <div className="grid grid-cols-3 gap-4">
        <div className="col-span-2 space-y-3">
          <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
            <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
              <FileText className="h-4 w-4 text-accent" /> 数据源
            </h2>

            {/* 源模式切换 */}
            <div className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel p-1">
              <button
                type="button"
                onClick={() => setSourceMode('file')}
                className={`flex-1 rounded-md px-3 py-1.5 text-xs transition-colors ${
                  sourceMode === 'file'
                    ? 'bg-accent text-white'
                    : 'text-text-secondary hover:text-text-primary'
                }`}
              >
                离线文件
              </button>
              <button
                type="button"
                onClick={() => setSourceMode('database')}
                className={`flex-1 rounded-md px-3 py-1.5 text-xs transition-colors ${
                  sourceMode === 'database'
                    ? 'bg-accent text-white'
                    : 'text-text-secondary hover:text-text-primary'
                }`}
              >
                数据库直连
              </button>
            </div>

            {sourceMode === 'file' && (
              <>
                <div className="space-y-1">
                  <label className="text-xs text-text-secondary">源文件</label>
                  <div className="flex gap-2">
                    <input
                      type="file"
                      accept=".csv,.xlsx,.xls,.parquet,.json,.ndjson"
                      onChange={handleFileUpload}
                      disabled={uploading}
                      className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-xs file:mr-2 file:rounded-md file:border-0 file:bg-accent file:px-2 file:py-1 file:text-xs file:text-white hover:file:bg-accent-hover focus:border-accent focus:outline-none disabled:opacity-40"
                    />
                    {uploading && (
                      <span className="flex items-center gap-1 text-[10px] text-text-muted">
                        <Loader2 className="h-3 w-3 animate-spin" />
                        {uploadProgress || '上传中...'}
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-2 text-[10px] text-text-muted">
                    <span>或输入服务器路径：</span>
                    <input
                      value={filePath}
                      onChange={(e) => setFilePath(e.target.value)}
                      placeholder="/path/to/data.csv"
                      className="flex-1 rounded border border-border bg-bg-panel px-2 py-1 text-[11px] focus:border-accent focus:outline-none"
                    />
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">格式</label>
                    <select
                      value={format}
                      onChange={(e) => setFormat(e.target.value)}
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    >
                      <option value="csv">CSV</option>
                      <option value="xlsx">Excel (.xlsx/.xls)</option>
                      <option value="parquet">Parquet</option>
                      <option value="json">JSON (ndjson)</option>
                    </select>
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">写入模式</label>
                    <select
                      value={writeMode}
                      onChange={(e) => setWriteMode(e.target.value as any)}
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    >
                      <option value="overwrite">Overwrite（覆盖）</option>
                      <option value="append">Append（追加）</option>
                      <option value="upsert">Upsert（更新或插入）</option>
                    </select>
                  </div>
                </div>
              </>
            )}

            {sourceMode === 'database' && (
              <div className="space-y-3">
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">数据库类型</label>
                    <select
                      value={dbType}
                      onChange={(e) => setDbType(e.target.value)}
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    >
                      <option value="postgresql">PostgreSQL</option>
                      <option value="mysql">MySQL / 达梦</option>
                      <option value="sqlite">SQLite</option>
                    </select>
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">写入模式</label>
                    <select
                      value={writeMode}
                      onChange={(e) => setWriteMode(e.target.value as any)}
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    >
                      <option value="overwrite">Overwrite（覆盖）</option>
                      <option value="append">Append（追加）</option>
                      <option value="upsert">Upsert（更新或插入）</option>
                    </select>
                  </div>
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">主机</label>
                    <input
                      value={dbHost}
                      onChange={(e) => setDbHost(e.target.value)}
                      placeholder="10.0.0.1"
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">端口</label>
                    <input
                      type="number"
                      value={dbPort}
                      onChange={(e) => setDbPort(Number(e.target.value))}
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">用户名</label>
                    <input
                      value={dbUser}
                      onChange={(e) => setDbUser(e.target.value)}
                      placeholder="postgres"
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">密码</label>
                    <input
                      type="password"
                      value={dbPassword}
                      onChange={(e) => setDbPassword(e.target.value)}
                      placeholder="********"
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">数据库</label>
                    <input
                      value={dbDatabase}
                      onChange={(e) => setDbDatabase(e.target.value)}
                      placeholder="erp"
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-xs text-text-secondary">源表</label>
                    <input
                      value={dbTable}
                      onChange={(e) => setDbTable(e.target.value)}
                      placeholder="public.orders"
                      className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                    />
                  </div>
                </div>
                <p className="text-[11px] text-text-muted">
                  连接密码仅用于本次预览/导入，不会持久化。
                </p>
              </div>
            )}
          </div>
        </div>

        {/* 目标表 + 操作 */}
        <div className="space-y-3">
          <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
            <h2 className="text-sm font-medium text-text-primary">目标</h2>

            <div className="space-y-1">
              <label className="text-xs text-text-secondary">目标表名 *</label>
              <input
                value={targetTable}
                onChange={(e) => setTargetTable(e.target.value)}
                placeholder="users"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
              <p className="text-[11px] text-text-muted">
                表不存在时自动创建，schema 根据文件推断
              </p>
            </div>

            <button
              onClick={doPreview}
              disabled={previewing || !(sourceMode === 'file' ? filePath : (dbHost && dbDatabase && dbTable))}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg border border-border bg-bg-panel px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
            >
              {previewing ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Eye className="h-3.5 w-3.5" />
              )}
              预览 Schema
            </button>

            <button
              onClick={doImport}
              disabled={importing || !targetTable || !(sourceMode === 'file' ? filePath : (dbHost && dbDatabase && dbTable))}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
            >
              {importing ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Upload className="h-3.5 w-3.5" />
              )}
              执行导入
            </button>

            <div className="my-1 flex items-center gap-2 text-[10px] text-text-muted">
              <div className="h-px flex-1 bg-border" />
              <span>大文件可后台异步执行</span>
              <div className="h-px flex-1 bg-border" />
            </div>

            <button
              onClick={doAsyncImport}
              disabled={asyncImporting || (sourceMode !== 'file') || (!filePath && !uploading) || !targetTable}
              className="flex w-full items-center justify-center gap-1.5 rounded-lg border border-accent/40 bg-accent-dim px-4 py-2 text-xs text-accent hover:bg-accent/10 disabled:opacity-40"
            >
              {asyncImporting ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Zap className="h-3.5 w-3.5" />
              )}
              后台异步导入
            </button>

            {pollingTaskId && importProgress && (
              <div className="space-y-2 rounded-lg border border-accent/30 bg-accent-dim/50 p-3">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="text-text-secondary">
                    {importProgress.total > 0
                      ? `${importProgress.processed.toLocaleString()} / ${importProgress.total.toLocaleString()}`
                      : `${importProgress.processed.toLocaleString()} 行`}
                  </span>
                  <span className="font-mono text-accent">
                    {importProgress.total > 0
                      ? `${Math.min(100, Math.round((importProgress.processed / importProgress.total) * 100))}%`
                      : '-'}
                  </span>
                </div>
                <div className="h-2 w-full rounded-full bg-bg-hover">
                  <div
                    className="h-2 rounded-full bg-accent transition-all"
                    style={{
                      width: importProgress.total > 0
                        ? `${Math.min(100, (importProgress.processed / importProgress.total) * 100)}%`
                        : '30%',
                    }}
                  />
                </div>
                {importProgress.skipped > 0 && (
                  <div className="text-[10px] text-warning">跳过 {importProgress.skipped} 行（类型转换错误）</div>
                )}
                <div className="flex gap-2">
                  <button
                    onClick={pauseImport}
                    className="flex items-center gap-1 rounded border border-warning/40 bg-warning/10 px-2 py-1 text-[10px] text-warning hover:bg-warning/20"
                  >
                    <Pause className="h-3 w-3" /> 暂停
                  </button>
                  <button
                    onClick={cancelImport}
                    className="flex items-center gap-1 rounded border border-danger/40 bg-danger/10 px-2 py-1 text-[10px] text-danger hover:bg-danger/20"
                  >
                    <Square className="h-3 w-3" /> 取消
                  </button>
                </div>
              </div>
            )}

            {asyncTaskId && !pollingTaskId && (
              <div className="flex items-center gap-2 rounded-lg border border-success/30 bg-success/5 px-3 py-2 text-[11px] text-success">
                <CheckCircle className="h-3.5 w-3.5 shrink-0" />
                <span>已创建后台任务</span>
                <code className="rounded bg-success/10 px-1 font-mono">{asyncTaskId.slice(0, 20)}…</code>
                <Link
                  to="/migration-tasks"
                  className="ml-auto flex items-center gap-0.5 hover:underline"
                >
                  查看进度 <ArrowUpRight className="h-3 w-3" />
                </Link>
              </div>
            )}
          </div>
        </div>
      </div>
      )}

      {/* 错误 */}
      {error && (
        <div className="flex items-center gap-2 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          {error}
        </div>
      )}

      {/* 预览结果 */}
      {preview && (
        <div className="space-y-4">
          {/* 概要 */}
          <div className="rounded-xl border border-border bg-bg-card p-5">
            <h2 className="mb-3 flex items-center gap-2 text-sm font-medium text-text-primary">
              <CheckCircle className="h-4 w-4 text-success" />
              预览结果
              <span className="ml-2 text-[11px] text-text-muted">
                共 {preview.total_rows.toLocaleString()} 行
              </span>
            </h2>

            {/* 风险警告 */}
            {preview.risks.length > 0 && (
              <div className="mb-3 space-y-1.5">
                {preview.risks
                  .sort((a, b) => b.severity - a.severity)
                  .map((r: any, i: number) => (
                    <div
                      key={i}
                      className="flex items-center gap-2 rounded-lg border border-warning/30 bg-warning/5 px-3 py-1.5 text-xs text-warning"
                    >
                      <AlertTriangle className="h-3 w-3 shrink-0" />
                      {r.message}
                    </div>
                  ))}
              </div>
            )}

            {/* 字段映射表（可编辑 + 拖拽排序） */}
            <div className="mb-3 flex items-center justify-between">
              <span className="text-xs text-text-secondary">
                拖拽行排序 · 点击编辑目标字段/转换规则 · 删除不需要的映射
              </span>
              <button
                onClick={resetMappings}
                className="text-[11px] text-accent hover:underline"
              >
                重置映射
              </button>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full text-xs">
                <thead>
                  <tr className="border-b border-border text-text-muted">
                    <th className="w-6 py-2"></th>
                    <th className="py-2 text-left font-medium">源字段</th>
                    <th className="py-2 text-left font-medium">源类型</th>
                    <th className="py-2 text-center font-medium"></th>
                    <th className="py-2 text-left font-medium">目标字段</th>
                    <th className="py-2 text-left font-medium">目标类型</th>
                    <th className="py-2 text-left font-medium">转换规则</th>
                    <th className="py-2 text-center font-medium">风险</th>
                    <th className="w-8 py-2"></th>
                  </tr>
                </thead>
                <tbody>
                  {displayMappings.map((m, i) => (
                    <tr
                      key={i}
                      draggable
                      onDragStart={() => onDragStart(i)}
                      onDragOver={(e) => onDragOver(e, i)}
                      onDrop={() => onDrop(i)}
                      className={`border-b border-border/50 ${dragIndex === i ? 'opacity-40' : ''} ${m.risk ? 'bg-warning/5' : ''}`}
                    >
                      <td className="py-2 cursor-grab active:cursor-grabbing text-text-muted">
                        <GripVertical className="h-3.5 w-3.5" />
                      </td>
                      <td className="py-2 text-text-primary">{m.source_field}</td>
                      <td className="py-2 font-mono text-text-muted">{m.source_type}</td>
                      <td className="py-2 text-center">
                        <ArrowRight className="mx-auto h-3 w-3 text-text-muted" />
                      </td>
                      <td className="py-2">
                        <input
                          value={m.target_field}
                          onChange={(e) => updateMappingField(i, 'target_field', e.target.value)}
                          className="w-full rounded border border-border bg-bg-panel px-1.5 py-0.5 text-xs text-text-primary focus:border-accent focus:outline-none"
                        />
                      </td>
                      <td className="py-2 font-mono text-text-muted">{m.target_type}</td>
                      <td className="py-2">
                        <select
                          value={m.transform}
                          onChange={(e) => updateMappingField(i, 'transform', e.target.value)}
                          className="w-full rounded border border-border bg-bg-panel px-1.5 py-0.5 text-[11px] text-text-primary focus:border-accent focus:outline-none"
                        >
                          {TRANSFORM_OPTIONS.map((opt) => (
                            <option key={opt.value} value={opt.value}>{opt.label}</option>
                          ))}
                        </select>
                      </td>
                      <td className="py-2 text-center">
                        {m.risk ? (
                          <AlertTriangle className="mx-auto h-3 w-3 text-warning" />
                        ) : (
                          <span className="text-success">✓</span>
                        )}
                      </td>
                      <td className="py-2">
                        <button
                          onClick={() => removeMapping(i)}
                          className="rounded p-0.5 text-text-muted hover:bg-danger/5 hover:text-danger"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>

          {/* 风险二次确认弹窗 */}
          {showRiskModal && (
            <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50">
              <div className="w-96 rounded-xl border border-border bg-bg-card p-6 space-y-4">
                <h3 className="flex items-center gap-2 text-sm font-medium text-warning">
                  <AlertTriangle className="h-5 w-5" />
                  检测到数据丢失风险
                </h3>
                <div className="space-y-1.5">
                  {displayMappings
                    .filter((m: any) => m.risk)
                    .map((m: any, i: number) => (
                      <div
                        key={i}
                        className="rounded-lg border border-warning/30 bg-warning/5 px-3 py-1.5 text-xs text-warning"
                      >
                        • {m.source_field} → {m.target_field}：{m.risk.message}
                      </div>
                    ))}
                </div>
                <p className="text-xs text-text-muted">
                  继续执行迁移将按上述规则处理。有风险的行可能被跳过或截断。
                </p>
                <div className="flex justify-end gap-2">
                  <button
                    onClick={() => setShowRiskModal(false)}
                    className="rounded-lg border border-border px-4 py-2 text-xs text-text-secondary hover:bg-bg-hover"
                  >
                    返回调整
                  </button>
                  <button
                    onClick={() => {
                      setAcknowledgedRisks(true)
                      setShowRiskModal(false)
                      doImport()
                    }}
                    className="rounded-lg bg-warning px-4 py-2 text-xs text-white hover:opacity-90"
                  >
                    我已了解风险，继续
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* 数据预览 */}
          {preview.preview_rows.length > 0 && (
            <div className="rounded-xl border border-border bg-bg-card p-5">
              <h3 className="mb-3 text-sm font-medium text-text-primary">数据预览（前 {preview.preview_rows.length} 行）</h3>
              <div className="max-h-60 overflow-auto">
                <table className="w-full text-xs">
                  <thead>
                    <tr className="border-b border-border text-text-muted">
                      {Object.keys(preview.preview_rows[0]).map((col) => (
                        <th key={col} className="py-2 pr-4 text-left font-medium">
                          {col}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {preview.preview_rows.map((row, i) => (
                      <tr key={i} className="border-b border-border/50">
                        {Object.values(row).map((val: any, j) => (
                          <td key={j} className="py-1.5 pr-4 text-text-secondary">
                            {val === null ? <span className="text-text-muted italic">null</span> : String(val)}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 映射模板管理 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
          <BookMarked className="h-4 w-4 text-accent" /> 映射模板
          {!templatesLoaded && (
            <button onClick={loadTemplates} className="ml-auto text-xs text-accent hover:underline">
              加载模板列表
            </button>
          )}
        </h2>

        {/* 保存模板 */}
        <div className="flex gap-2">
          <input
            value={templateName}
            onChange={(e) => setTemplateName(e.target.value)}
            placeholder="模板名称（如：PostgreSQL → 用户表）"
            className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
          />
          <button
            onClick={saveAsTemplate}
            disabled={savingTemplate || !preview || !templateName.trim()}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            {savingTemplate ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
            保存当前映射
          </button>
        </div>

        {/* 模板错误 */}
        {templateError && (
          <div className="flex items-center gap-2 rounded-lg border border-danger/30 bg-danger/5 px-3 py-1.5 text-xs text-danger">
            <AlertTriangle className="h-3 w-3 shrink-0" />
            {templateError}
          </div>
        )}

        {/* 已保存模板列表 */}
        {templatesLoaded && templates.length > 0 && (
          <div className="space-y-1.5">
            <div className="text-xs text-text-secondary">已保存模板（{templates.length}）</div>
            {templates.map((tpl) => (
              <div
                key={tpl.name}
                className="flex items-center gap-2 rounded-lg border border-border/60 bg-bg-panel px-3 py-2"
              >
                <div className="flex-1 min-w-0">
                  <div className="text-xs font-medium text-text-primary truncate">{tpl.name}</div>
                  <div className="text-[11px] text-text-muted">
                    {tpl.source_type} → {tpl.target_table} · 使用 {tpl.use_count} 次
                    {tpl.last_used && ` · ${new Date(tpl.last_used).toLocaleDateString()}`}
                  </div>
                </div>
                <button
                  onClick={() => loadTemplate(tpl.name)}
                  title="套用此模板的映射规则到当前预览"
                  className="flex items-center gap-1 rounded px-2 py-1 text-[11px] text-accent hover:bg-bg-hover"
                >
                  <ArrowRight className="h-3 w-3" /> 套用
                </button>
                <button
                  onClick={() => useTemplate(tpl.name)}
                  title="记录一次使用"
                  className="rounded px-1.5 py-1 text-text-muted hover:bg-bg-hover"
                >
                  <History className="h-3 w-3" />
                </button>
                <button
                  onClick={() => deleteTemplate(tpl.name)}
                  title="删除模板"
                  className="rounded px-1.5 py-1 text-danger hover:bg-danger/5"
                >
                  <Trash2 className="h-3 w-3" />
                </button>
              </div>
            ))}
          </div>
        )}
        {templatesLoaded && templates.length === 0 && (
          <div className="text-xs text-text-muted italic">暂无保存的模板</div>
        )}
      </div>

      {/* 导入结果 */}
      {stats && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4">
          <h3 className="flex items-center gap-1.5 text-sm font-medium text-success">
            <CheckCircle className="h-4 w-4" />
            导入完成
          </h3>
          <div className="mt-3 grid grid-cols-4 gap-4">
            <div>
              <div className="text-2xl font-semibold text-text-primary">
                {stats.rows_copied.toLocaleString()}
              </div>
              <div className="text-[11px] text-text-muted">已导入行数</div>
            </div>
            <div>
              <div className="text-2xl font-semibold text-text-primary">
                {stats.rows_in_source.toLocaleString()}
              </div>
              <div className="text-[11px] text-text-muted">源行数</div>
            </div>
            <div>
              <div className="text-2xl font-semibold text-text-primary">{stats.rows_skipped}</div>
              <div className="text-[11px] text-text-muted">跳过行数</div>
            </div>
            <div>
              <div className="text-2xl font-semibold text-text-primary">
                {stats.elapsed_secs.toFixed(2)}s
              </div>
              <div className="text-[11px] text-text-muted">耗时</div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
