import { useState } from 'react'
import {
  Upload, Loader2, CheckCircle, AlertTriangle, Eye,
  Download, Zap,
} from 'lucide-react'
import { api, type PreviewResponse, type ImportStats, type FieldMappingDto } from '../lib/api'
import SourceConfig from './DataImportSourceConfig'
import MappingEditor from './DataImportMappingEditor'
import TemplateManager from './DataImportTemplateManager'
import ProgressBar from './DataImportProgress'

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
  // 风险二次确认弹窗
  const [showRiskModal, setShowRiskModal] = useState(false)
  const [acknowledgedRisks, setAcknowledgedRisks] = useState(false)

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

  function resetMappings() {
    if (!preview) return
    setEditableMappings(preview.mappings.map((m) => ({ ...m })))
  }

  // 当前展示的映射（编辑后有值用编辑的，否则用原始）
  const displayMappings = editableMappings.length > 0 ? editableMappings : (preview?.mappings || [])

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

  async function executeImport(payload: any) {
    setImporting(true)
    setStats(null)
    setError('')
    try {
      const resp = await api.importExecute(payload)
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

  async function doImport() {
    const currentMappings = editableMappings.length > 0 ? editableMappings : (preview?.mappings || [])
    const hasRisks = currentMappings.some((m: any) => m.risk)
    if (hasRisks && !acknowledgedRisks) {
      setShowRiskModal(true)
      return
    }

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
    await executeImport(payload)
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
        {/* 数据源 */}
        <div className="col-span-2 space-y-3">
          <SourceConfig
            sourceMode={sourceMode}
            onSourceModeChange={setSourceMode}
            filePath={filePath}
            onFilePathChange={setFilePath}
            format={format}
            onFormatChange={setFormat}
            writeMode={writeMode}
            onWriteModeChange={(m) => setWriteMode(m as any)}
            uploading={uploading}
            uploadProgress={uploadProgress}
            onFileUpload={handleFileUpload}
            dbType={dbType}
            onDbTypeChange={setDbType}
            dbHost={dbHost}
            onDbHostChange={setDbHost}
            dbPort={dbPort}
            onDbPortChange={setDbPort}
            dbUser={dbUser}
            onDbUserChange={setDbUser}
            dbPassword={dbPassword}
            onDbPasswordChange={setDbPassword}
            dbDatabase={dbDatabase}
            onDbDatabaseChange={setDbDatabase}
            dbTable={dbTable}
            onDbTableChange={setDbTable}
          />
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

            <ProgressBar
              pollingTaskId={pollingTaskId}
              importProgress={importProgress}
              asyncTaskId={asyncTaskId}
              onPause={pauseImport}
              onCancel={cancelImport}
            />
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
          {/* 概要 + 风险警告 */}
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
          </div>

          {/* 字段映射表（可编辑 + 拖拽排序） */}
          <MappingEditor
            mappings={displayMappings}
            onMappingsChange={setEditableMappings}
            previewRowsCount={preview.total_rows}
            onReset={resetMappings}
          />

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
                    onClick={async () => {
                      setAcknowledgedRisks(true)
                      setShowRiskModal(false)
                      const currentMappings = editableMappings.length > 0 ? editableMappings : (preview?.mappings || [])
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
                      await executeImport(payload)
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
      <TemplateManager
        preview={preview}
        editableMappings={editableMappings}
        onApplyMappings={setEditableMappings}
      />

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
