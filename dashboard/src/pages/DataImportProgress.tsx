import { Link } from 'react-router-dom'
import { Pause, Square, CheckCircle } from 'lucide-react'

interface ProgressBarProps {
  pollingTaskId: string
  importProgress: { processed: number; total: number; skipped: number } | null
  asyncTaskId: string
  onPause: () => void
  onCancel: () => void
}

/**
 * 导入进度条（DataImport 子组件）
 *
 * 两种状态：
 * 1. 正在轮询：显示进度条 + 百分比 + 暂停/取消按钮
 * 2. 后台任务已创建但未轮询：显示 task_id + 跳转到迁移任务页面
 */
export default function ProgressBar({
  pollingTaskId,
  importProgress,
  asyncTaskId,
  onPause,
  onCancel,
}: ProgressBarProps) {
  if (!pollingTaskId && !asyncTaskId) return null

  if (pollingTaskId && importProgress) {
    const percent =
      importProgress.total > 0
        ? Math.min(100, Math.round((importProgress.processed / importProgress.total) * 100))
        : null

    return (
      <div className="space-y-2 rounded-lg border border-accent/30 bg-accent-dim/50 p-3">
        <div className="flex items-center justify-between text-[11px]">
          <span className="text-text-secondary">
            {importProgress.total > 0
              ? `${importProgress.processed.toLocaleString()} / ${importProgress.total.toLocaleString()}`
              : `${importProgress.processed.toLocaleString()} 行`}
          </span>
          <span className="font-mono text-accent">
            {percent !== null ? `${percent}%` : '-'}
          </span>
        </div>
        <div className="h-2 w-full rounded-full bg-bg-hover">
          <div
            className="h-2 rounded-full bg-accent transition-all"
            style={{
              width: percent !== null ? `${percent}%` : '30%',
            }}
          />
        </div>
        {importProgress.skipped > 0 && (
          <div className="text-[10px] text-warning">跳过 {importProgress.skipped} 行（类型转换错误）</div>
        )}
        <div className="flex gap-2">
          <button
            onClick={onPause}
            className="flex items-center gap-1 rounded border border-warning/40 bg-warning/10 px-2 py-1 text-[10px] text-warning hover:bg-warning/20"
          >
            <Pause className="h-3 w-3" /> 暂停
          </button>
          <button
            onClick={onCancel}
            className="flex items-center gap-1 rounded border border-danger/40 bg-danger/10 px-2 py-1 text-[10px] text-danger hover:bg-danger/20"
          >
            <Square className="h-3 w-3" /> 取消
          </button>
        </div>
      </div>
    )
  }

  // asyncTaskId && !pollingTaskId — 已创建后台任务
  return (
    <div className="flex items-center gap-2 rounded-lg border border-success/30 bg-success/5 px-3 py-2 text-[11px] text-success">
      <CheckCircle className="h-3.5 w-3.5 shrink-0" />
      <span>已创建后台任务</span>
      <code className="rounded bg-success/10 px-1 font-mono">{asyncTaskId.slice(0, 20)}…</code>
      <Link
        to="/migration-tasks"
        className="ml-auto flex items-center gap-0.5 hover:underline"
      >
        查看进度 <span className="inline-block">↗</span>
      </Link>
    </div>
  )
}
