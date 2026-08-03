import { useState } from 'react'
import {
  ShieldCheck, Loader2, AlertTriangle, CheckCircle, XCircle,
  FileText, Database, Play,
} from 'lucide-react'
import { api } from '../lib/api'

type SourceType = 'file' | 'table'

interface SampleComparison {
  row_index: number
  field: string
  source_value: any
  target_value: any
  status: 'consistent' | 'warning' | 'mismatch'
  diff_note: string
}

interface VerificationReport {
  source_table: string
  target_table: string
  source_row_count: number
  target_row_count: number
  field_count: number
  target_field_count: number
  pk_duplicate_count: number
  pk_duplicate_samples: string[]
  null_loss_count: number
  null_loss_samples: SampleComparison[]
  errors: string[]
  precision_warnings: string[]
  sample_results: SampleComparison[]
  verified_at: string
  status: 'passed' | 'row_count_mismatch' | 'failed'
}

const STATUS_BADGE: Record<string, { bg: string; text: string; label: string; icon: any }> = {
  passed: { bg: 'bg-success/10', text: 'text-success', label: '通过', icon: CheckCircle },
  row_count_mismatch: { bg: 'bg-warning/10', text: 'text-warning', label: '行数不一致', icon: AlertTriangle },
  failed: { bg: 'bg-danger/10', text: 'text-danger', label: '失败', icon: XCircle },
}

const SAMPLE_BADGE: Record<string, string> = {
  consistent: 'text-success',
  warning: 'text-warning',
  mismatch: 'text-danger',
}

export default function MigrationVerify() {
  const [sourceType, setSourceType] = useState<SourceType>('file')
  const [filePath, setFilePath] = useState('')
  const [format, setFormat] = useState('csv')
  const [tableName, setTableName] = useState('')
  const [targetTable, setTargetTable] = useState('')
  const [sampleSize, setSampleSize] = useState(100)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [report, setReport] = useState<VerificationReport | null>(null)

  async function runVerify() {
    const sourceOk = sourceType === 'file' ? filePath.trim() : tableName.trim()
    if (!sourceOk || !targetTable.trim()) return
    setLoading(true)
    setError('')
    setReport(null)
    try {
      const resp = await api.migrationVerify({
        source:
          sourceType === 'file'
            ? { type: 'file', path: filePath.trim(), format }
            : { type: 'table', name: tableName.trim() },
        target_table: targetTable.trim(),
        sample_size: sampleSize,
      })
      setReport(resp.data || null)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setLoading(false)
    }
  }

  const canRun =
    (sourceType === 'file' ? !!filePath.trim() : !!tableName.trim()) && !!targetTable.trim()

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <ShieldCheck className="h-5 w-5 text-accent" /> 迁移验证
      </h1>
      <p className="text-xs text-text-muted">
        对比源数据与目标 PKS 表的一致性：行数、字段数、精度风险、抽样逐字段比对。
      </p>

      {error && (
        <div className="flex items-center gap-2 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          {error}
        </div>
      )}

      {/* 配置面板 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-4">
        <div className="space-y-3">
          <div>
            <label className="text-xs text-text-secondary">源类型</label>
            <div className="mt-1 flex gap-2">
              <button
                onClick={() => setSourceType('file')}
                className={`flex items-center gap-1.5 rounded-lg border px-3 py-2 text-xs ${
                  sourceType === 'file'
                    ? 'border-accent bg-accent-dim text-accent'
                    : 'border-border bg-bg-panel text-text-secondary hover:bg-bg-hover'
                }`}
              >
                <FileText className="h-3.5 w-3.5" /> 文件
              </button>
              <button
                onClick={() => setSourceType('table')}
                className={`flex items-center gap-1.5 rounded-lg border px-3 py-2 text-xs ${
                  sourceType === 'table'
                    ? 'border-accent bg-accent-dim text-accent'
                    : 'border-border bg-bg-panel text-text-secondary hover:bg-bg-hover'
                }`}
              >
                <Database className="h-3.5 w-3.5" /> 表
              </button>
            </div>
          </div>

          {sourceType === 'file' ? (
            <div className="grid grid-cols-3 gap-2">
              <div className="col-span-2">
                <label className="text-xs text-text-secondary">文件路径 *</label>
                <input
                  value={filePath}
                  onChange={(e) => setFilePath(e.target.value)}
                  className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                  placeholder="/data/upload/orders.csv"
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
          ) : (
            <div>
              <label className="text-xs text-text-secondary">源表名 *</label>
              <input
                value={tableName}
                onChange={(e) => setTableName(e.target.value)}
                className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                placeholder="pg_orders"
              />
            </div>
          )}

          <div className="grid grid-cols-3 gap-2">
            <div className="col-span-2">
              <label className="text-xs text-text-secondary">目标 PKS 表 *</label>
              <input
                value={targetTable}
                onChange={(e) => setTargetTable(e.target.value)}
                className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
                placeholder="orders"
              />
            </div>
            <div>
              <label className="text-xs text-text-secondary">抽样行数</label>
              <input
                type="number"
                value={sampleSize}
                min={0}
                onChange={(e) => setSampleSize(Number(e.target.value))}
                className="mt-1 w-full rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none"
              />
            </div>
          </div>
        </div>

        <div className="flex justify-end">
          <button
            onClick={runVerify}
            disabled={!canRun || loading}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
          >
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
            开始验证
          </button>
        </div>
      </div>

      {/* 验证报告 */}
      {report && <VerifyReport report={report} />}
    </div>
  )
}

function VerifyReport({ report }: { report: VerificationReport }) {
  const cfg = STATUS_BADGE[report.status] || STATUS_BADGE.failed
  const StatusIcon = cfg.icon
  const diff = report.source_row_count - report.target_row_count

  return (
    <div className="space-y-4">
      {/* 汇总状态 */}
      <div className="flex items-center gap-3 rounded-xl border border-border bg-bg-card p-5">
        <div className={`flex h-12 w-12 items-center justify-center rounded-full ${cfg.bg}`}>
          <StatusIcon className={`h-6 w-6 ${cfg.text}`} />
        </div>
        <div>
          <div className={`text-lg font-semibold ${cfg.text}`}>{cfg.label}</div>
          <div className="text-[10px] text-text-muted">
            {report.source_table} → {report.target_table} · {new Date(report.verified_at).toLocaleString()}
          </div>
        </div>
      </div>

      {/* 行数/字段概览 */}
      <div className="grid grid-cols-4 gap-4">
        <StatBox label="源行数" value={report.source_row_count.toLocaleString()} />
        <StatBox label="目标行数" value={report.target_row_count.toLocaleString()} />
        <StatBox
          label="行数差异"
          value={diff > 0 ? `+${diff.toLocaleString()}` : diff.toLocaleString()}
          color={diff === 0 ? 'text-success' : 'text-warning'}
        />
        <StatBox
          label="字段数（源/目标）"
          value={`${report.field_count} / ${report.target_field_count ?? 0}`}
          color={report.field_count === (report.target_field_count ?? 0) ? 'text-success' : 'text-warning'}
        />
      </div>

      {/* 主键唯一性检查 */}
      {report.pk_duplicate_count > 0 && (
        <div className="rounded-xl border border-danger/30 bg-danger/5 p-4 space-y-2">
          <div className="flex items-center gap-2 text-sm font-medium text-danger">
            <AlertTriangle className="h-4 w-4" /> 主键重复（{report.pk_duplicate_count} 条）
          </div>
          <div className="pl-6 text-xs text-danger/90">
            目标表存在重复主键值，可能导致数据覆盖或查询异常。
          </div>
          {report.pk_duplicate_samples.length > 0 && (
            <div className="pl-6 text-xs text-text-muted">
              示例：{report.pk_duplicate_samples.map((s) => `"${s}"`).join('、')}
            </div>
          )}
        </div>
      )}

      {/* 空值丢失检查 */}
      {report.null_loss_count > 0 && (
        <div className="rounded-xl border border-danger/30 bg-danger/5 p-4 space-y-2">
          <div className="flex items-center gap-2 text-sm font-medium text-danger">
            <XCircle className="h-4 w-4" /> 空值丢失（{report.null_loss_count} 字段）
          </div>
          <div className="pl-6 text-xs text-danger/90">
            源中非空的字段在目标中变为空，表示可能存在数据丢失。
          </div>
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">字段</th>
                  <th className="py-2 text-left font-medium">源（非空数）</th>
                  <th className="py-2 text-left font-medium">目标（非空数）</th>
                  <th className="py-2 text-left font-medium">差异说明</th>
                </tr>
              </thead>
              <tbody>
                {report.null_loss_samples.map((s, i) => (
                  <tr key={i} className="border-b border-border/50">
                    <td className="py-1.5 text-text-primary">{s.field}</td>
                    <td className="py-1.5 font-mono text-text-secondary">{fmt(s.source_value)}</td>
                    <td className="py-1.5 font-mono text-text-secondary">{fmt(s.target_value)}</td>
                    <td className="py-1.5 text-text-muted">{s.diff_note || '-'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 错误列表 */}
      {report.errors.length > 0 && (
        <div className="rounded-xl border border-danger/30 bg-danger/5 p-4 space-y-1.5">
          <div className="flex items-center gap-2 text-sm font-medium text-danger">
            <XCircle className="h-4 w-4" /> 硬错误（{report.errors.length}）
          </div>
          {report.errors.map((err, i) => (
            <div key={i} className="pl-6 text-xs text-danger/90">• {err}</div>
          ))}
        </div>
      )}

      {/* 精度警告 */}
      {report.precision_warnings.length > 0 && (
        <div className="rounded-xl border border-warning/30 bg-warning/5 p-4 space-y-1.5">
          <div className="flex items-center gap-2 text-sm font-medium text-warning">
            <AlertTriangle className="h-4 w-4" /> 精度/类型风险（{report.precision_warnings.length}）
          </div>
          {report.precision_warnings.map((w, i) => (
            <div key={i} className="pl-6 text-xs text-warning/90">• {w}</div>
          ))}
        </div>
      )}

      {/* 抽样比对明细 */}
      {report.sample_results.length > 0 && (
        <div className="rounded-xl border border-border bg-bg-card p-5">
          <h3 className="mb-3 text-sm font-medium text-text-primary">抽样比对明细</h3>
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">行</th>
                  <th className="py-2 text-left font-medium">字段</th>
                  <th className="py-2 text-left font-medium">源值</th>
                  <th className="py-2 text-left font-medium">目标值</th>
                  <th className="py-2 text-left font-medium">状态</th>
                  <th className="py-2 text-left font-medium">差异说明</th>
                </tr>
              </thead>
              <tbody>
                {report.sample_results.map((s, i) => (
                  <tr key={i} className="border-b border-border/50">
                    <td className="py-1.5 text-text-muted">#{s.row_index}</td>
                    <td className="py-1.5 text-text-primary">{s.field}</td>
                    <td className="py-1.5 font-mono text-text-secondary">{fmt(s.source_value)}</td>
                    <td className="py-1.5 font-mono text-text-secondary">{fmt(s.target_value)}</td>
                    <td className={`py-1.5 ${SAMPLE_BADGE[s.status] || 'text-text-muted'}`}>
                      {s.status}
                    </td>
                    <td className="py-1.5 text-text-muted">{s.diff_note || '-'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {/* 无抽样数据时的提示 */}
      {report.sample_results.length === 0 &&
        report.errors.length === 0 &&
        report.pk_duplicate_count === 0 &&
        report.null_loss_count === 0 &&
        report.status === 'passed' && (
        <div className="rounded-xl border border-success/30 bg-success/5 p-4 text-center text-sm text-success">
          <CheckCircle className="mx-auto mb-1 h-5 w-5" />
          全部通过，无抽样差异
        </div>
      )}
    </div>
  )
}

function StatBox({ label, value, color }: { label: string; value: string; color?: string }) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-4">
      <div className="text-[11px] text-text-muted">{label}</div>
      <div className={`mt-1 text-2xl font-semibold ${color || 'text-text-primary'}`}>{value}</div>
    </div>
  )
}

function fmt(v: any): string {
  if (v === null || v === undefined) return '∅'
  if (typeof v === 'object') return JSON.stringify(v)
  return String(v)
}
