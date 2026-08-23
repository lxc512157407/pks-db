import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ScrollText, RefreshCw, ShieldCheck, ShieldAlert, Loader2 } from 'lucide-react'
import { api } from '../lib/api'
import type { AuditVerifyResult } from '../lib/api'

interface AuditEntry {
  timestamp: string
  agent_id: string
  operation: string
  table: string
  filters: any
  result: string
  rows_affected: number
  trace_id?: string | null
  ip?: string | null
}

export default function AuditLog() {
  const [tableFilter, setTableFilter] = useState('')
  const [limit] = useState(100)

  // ── 服务端状态走 useQuery（plan31 3.3）：审计日志离线可查（合规追溯兜底） ──
  // queryKey 含 tableFilter——过滤词变化自动重查（替代原 useEffect 依赖触发）。
  const logQuery = useQuery({
    queryKey: ['audit-log', limit, tableFilter],
    queryFn: () =>
      api.auditLog(limit, tableFilter || undefined).then((r) => ({
        entries: (r.data?.entries || []) as AuditEntry[],
        total: r.data?.total || 0,
      })),
  })
  const entries = logQuery.data?.entries || []
  const total = logQuery.data?.total || 0
  const loading = logQuery.isFetching
  const error = logQuery.error?.message || ''

  function loadLog() {
    logQuery.refetch()
  }

  // ── 审计状态 + 链校验（plan26 3.9）；状态卡失败不阻塞列表（retry:false 静默） ──
  const statusQuery = useQuery({
    queryKey: ['audit-status'],
    queryFn: () => api.getAuditStatus().then((r) => r.data),
    retry: false,
  })
  const status = statusQuery.data ?? null
  const [verifyResult, setVerifyResult] = useState<AuditVerifyResult | null>(null)
  const [verifying, setVerifying] = useState(false)

  async function verifyChain() {
    setVerifying(true)
    setVerifyResult(null)
    try {
      const r = await api.verifyAuditChain()
      setVerifyResult(r.data)
    } catch (e: any) {
      // 链校验请求失败也按"校验未通过"展示（不与列表 error 混流）
      setVerifyResult({ chain_intact: false, checked: 0, message: e.message })
    } finally {
      setVerifying(false)
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <ScrollText className="h-5 w-5 text-accent" /> 审计日志
        </h1>
        <div className="flex items-center gap-2">
          <input
            value={tableFilter}
            onChange={(e) => setTableFilter(e.target.value)}
            placeholder="按表名过滤（可选）"
            className="rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs focus:border-accent focus:outline-none"
          />
          <button
            onClick={loadLog}
            disabled={loading}
            className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
          >
            {loading && <RefreshCw className="h-3.5 w-3.5 animate-spin" />}
            刷新
          </button>
        </div>
      </div>

      <p className="text-xs text-text-muted">
        最近 {entries.length} 条审计记录（共 {total} 条）。展示所有写操作（import / export / localize / query）的审计 trail。
      </p>

      {/* ── 审计状态与完整性（plan26 3.9） ── */}
      {status && (
        <div className="rounded-xl border border-border bg-bg-card p-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-4 text-[11px] text-text-muted">
              <span className="flex items-center gap-1">
                {verifyResult ? (
                  verifyResult.chain_intact ? (
                    <ShieldCheck className="h-3.5 w-3.5 text-success" />
                  ) : (
                    <ShieldAlert className="h-3.5 w-3.5 text-danger" />
                  )
                ) : (
                  <ShieldCheck className="h-3.5 w-3.5 text-accent" />
                )}
                SM3 哈希链
                {verifyResult &&
                  (verifyResult.chain_intact ? '完整' : '断裂')}
              </span>
              {status.retention.enabled ? (
                <>
                  <span>保留 {status.retention.retention_days} 天</span>
                  <span>归档目录 {status.retention.archive_dir}</span>
                  <span>GC 间隔 {status.retention.gc_interval_secs}s</span>
                </>
              ) : (
                <span>无限留存（retention_days=0，GC 未启动）</span>
              )}
            </div>
            <button
              onClick={verifyChain}
              disabled={verifying}
              className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover disabled:opacity-40"
            >
              {verifying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <ShieldCheck className="h-3.5 w-3.5" />}
              {verifying ? '校验中…' : '校验哈希链'}
            </button>
          </div>
          {verifyResult && (
            <p className={`mt-2 text-[11px] ${verifyResult.chain_intact ? 'text-success' : 'text-danger'}`}>
              {verifyResult.chain_intact
                ? `已校验 ${verifyResult.checked} 条记录：链完整，未检测到篡改。`
                : `链断裂（已检 ${verifyResult.checked} 条）：${verifyResult.first_break}`}
            </p>
          )}
          <p className="mt-1.5 text-[10px] text-text-muted">
            保留期 / 归档目录 / GC 间隔为构建期参数（C 类·重启生效，配置走 pks.toml [audit] 段）；
            超 retention_days 的记录由后台线程先归档 WORM 文件再从热表删除，链首锚点随之推进（链不断裂）。
          </p>
        </div>
      )}

      {error && (
        <div className="rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          {error}
        </div>
      )}

      <div className="rounded-xl border border-border bg-bg-card">
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead>
              <tr className="border-b border-border text-text-secondary">
                <th className="px-4 py-3 font-medium">时间</th>
                <th className="px-4 py-3 font-medium">操作</th>
                <th className="px-4 py-3 font-medium">表</th>
                <th className="px-4 py-3 font-medium">操作者</th>
                <th className="px-4 py-3 font-medium">结果</th>
                <th className="px-4 py-3 font-medium">影响行数</th>
                <th className="px-4 py-3 font-medium">来源 IP</th>
                <th className="px-4 py-3 font-medium">详情</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {entries.length === 0 && !loading && (
                <tr>
                  <td colSpan={8} className="px-4 py-8 text-center text-text-muted">
                    暂无审计记录
                  </td>
                </tr>
              )}
              {entries.map((entry, idx) => (
                <tr key={`${entry.timestamp}-${idx}`} className="hover:bg-bg-hover/50">
                  <td className="px-4 py-2.5 font-mono text-text-secondary">
                    {entry.timestamp}
                  </td>
                  <td className="px-4 py-2.5">
                    <span className="rounded-full bg-bg-panel px-2 py-0.5 text-text-primary">
                      {entry.operation}
                    </span>
                  </td>
                  <td className="px-4 py-2.5 font-mono">{entry.table}</td>
                  <td className="px-4 py-2.5 text-text-secondary">{entry.agent_id}</td>
                  <td className="px-4 py-2.5">
                    {entry.result === 'success' ? (
                      <span className="text-emerald-600">成功</span>
                    ) : (
                      <span className="text-rose-600">失败</span>
                    )}
                  </td>
                  <td className="px-4 py-2.5 font-mono">{entry.rows_affected.toLocaleString()}</td>
                  <td className="px-4 py-2.5 font-mono text-text-secondary">
                    {entry.ip || '-'}
                  </td>
                  <td className="px-4 py-2.5">
                    <details className="group">
                      <summary className="cursor-pointer text-accent hover:underline">
                        查看参数
                      </summary>
                      <pre className="mt-1 rounded-lg bg-bg-panel p-2 text-[10px] text-text-secondary">
                        {JSON.stringify(entry.filters, null, 2)}
                      </pre>
                    </details>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  )
}
