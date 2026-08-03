import { Loader2 } from 'lucide-react'

interface SourceConfigProps {
  sourceMode: 'file' | 'database'
  onSourceModeChange: (mode: 'file' | 'database') => void
  filePath: string
  onFilePathChange: (path: string) => void
  format: string
  onFormatChange: (format: string) => void
  writeMode: string
  onWriteModeChange: (mode: string) => void
  uploading: boolean
  uploadProgress: string
  onFileUpload: (e: React.ChangeEvent<HTMLInputElement>) => void
  dbType: string
  onDbTypeChange: (type: string) => void
  dbHost: string
  onDbHostChange: (host: string) => void
  dbPort: number
  onDbPortChange: (port: number) => void
  dbUser: string
  onDbUserChange: (user: string) => void
  dbPassword: string
  onDbPasswordChange: (password: string) => void
  dbDatabase: string
  onDbDatabaseChange: (db: string) => void
  dbTable: string
  onDbTableChange: (table: string) => void
}

/**
 * 数据源配置（DataImport 子组件）
 *
 * 双模式：
 * - 离线文件：浏览器上传 / 服务器路径 + 格式选择
 * - 数据库直连：PG/MySQL/SQLite 连接表单
 */
export default function SourceConfig({
  sourceMode,
  onSourceModeChange,
  filePath,
  onFilePathChange,
  format,
  onFormatChange,
  writeMode,
  onWriteModeChange,
  uploading,
  uploadProgress,
  onFileUpload,
  dbType,
  onDbTypeChange,
  dbHost,
  onDbHostChange,
  dbPort,
  onDbPortChange,
  dbUser,
  onDbUserChange,
  dbPassword,
  onDbPasswordChange,
  dbDatabase,
  onDbDatabaseChange,
  dbTable,
  onDbTableChange,
}: SourceConfigProps) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
      <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
        <span className="inline-block">📄</span>
        数据源
      </h2>

      {/* 源模式切换 */}
      <div className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel p-1">
        <button
          type="button"
          onClick={() => onSourceModeChange('file')}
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
          onClick={() => onSourceModeChange('database')}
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
                onChange={onFileUpload}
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
                onChange={(e) => onFilePathChange(e.target.value)}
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
                onChange={(e) => onFormatChange(e.target.value)}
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
                onChange={(e) => onWriteModeChange(e.target.value)}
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
                onChange={(e) => onDbTypeChange(e.target.value)}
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
                onChange={(e) => onWriteModeChange(e.target.value)}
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
                onChange={(e) => onDbHostChange(e.target.value)}
                placeholder="10.0.0.1"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">端口</label>
              <input
                type="number"
                value={dbPort}
                onChange={(e) => onDbPortChange(Number(e.target.value))}
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">用户名</label>
              <input
                value={dbUser}
                onChange={(e) => onDbUserChange(e.target.value)}
                placeholder="postgres"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">密码</label>
              <input
                type="password"
                value={dbPassword}
                onChange={(e) => onDbPasswordChange(e.target.value)}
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
                onChange={(e) => onDbDatabaseChange(e.target.value)}
                placeholder="erp"
                className="w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs text-text-secondary">源表</label>
              <input
                value={dbTable}
                onChange={(e) => onDbTableChange(e.target.value)}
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
  )
}
