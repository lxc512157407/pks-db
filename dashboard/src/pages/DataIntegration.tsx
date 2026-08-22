import { useState, useEffect } from 'react'
import {
  Database, Upload, CloudUpload, ArrowRight,
  AlertTriangle, Zap, Search,
} from 'lucide-react'
import { api, type ForeignLocalizationInfo } from '../lib/api'

export default function DataIntegration() {
  const [tables, setTables] = useState<ForeignLocalizationInfo[]>([])
  const [error, setError] = useState('')

  async function loadList() {
    setError('')
    try {
      const resp = await api.foreignStats()
      setTables(resp.data.tables || [])
    } catch (e: any) {
      setError(e.message)
    }
  }

  useEffect(() => {
    loadList()
  }, [])

  const localized = tables.filter((t) => t.localized)
  const transitioning = tables.filter((t) => !t.localized && t.rows_copied > 0)
  const dormant = tables.filter((t) => !t.localized && t.rows_copied === 0)
  const totalRows = tables.reduce((sum, t) => sum + t.rows_copied, 0)

  return (
    <div className="animate-fade-in space-y-4">
      <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
        <Database className="h-5 w-5 text-accent" /> 数据接入
      </h1>
      <p className="text-xs text-text-muted">
        统一管理数据导入导出、外部数据源注册与本地化进度。
      </p>

      {error && (
        <div className="space-y-1 rounded-xl border border-danger/30 bg-danger/5 p-3 text-sm text-danger">
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            {error}
          </div>
          {error.includes('404') && (
            <p className="pl-6 text-xs text-text-muted">
              数据接入统计依赖的迁移 API 未编译进当前服务端（datafusion-integration feature 编译期门控）——
              需要数据迁移/联邦查询请启用 feature 重新构建。
            </p>
          )}
        </div>
      )}

      {/* 概览卡片 */}
      <div className="grid grid-cols-4 gap-4">
        <StatCard
          icon={<Database className="h-4 w-4 text-accent" />}
          label="已注册外部表"
          value={tables.length.toString()}
          sub={`${localized.length} 已本地化`}
        />
        <StatCard
          icon={<Zap className="h-4 w-4 text-success" />}
          label="已本地化"
          value={localized.length.toString()}
          sub="查询走 DSQP 快路径"
        />
        <StatCard
          icon={<Search className="h-4 w-4 text-warning" />}
          label="过渡中"
          value={transitioning.length.toString()}
          sub="联邦查询自动复制"
        />
        <StatCard
          icon={<CloudUpload className="h-4 w-4 text-text-muted" />}
          label="已复制总行数"
          value={totalRows.toLocaleString()}
          sub={`${dormant.length} 个未查询`}
        />
      </div>

      {/* 外部表列表 */}
      <div className="rounded-xl border border-border bg-bg-card p-5 space-y-3">
        <div className="flex items-center justify-between">
          <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
            <CloudUpload className="h-4 w-4 text-accent" /> 外部数据源
          </h2>
          <div className="flex gap-2">
            <a
              href="/data-import"
              className="flex items-center gap-1 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
            >
              <Upload className="h-3.5 w-3.5" /> 数据迁移
            </a>
            <a
              href="/external-sources"
              className="flex items-center gap-1 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover"
            >
              <ArrowRight className="h-3.5 w-3.5" /> 管理外部源
            </a>
          </div>
        </div>

        {tables.length === 0 ? (
          <div className="py-8 text-center text-xs text-text-muted">
            暂无已注册的外部数据源，前往「外部数据源」页面注册
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-border text-text-muted">
                  <th className="py-2 text-left font-medium">表名</th>
                  <th className="py-2 text-left font-medium">源</th>
                  <th className="py-2 text-left font-medium">状态</th>
                  <th className="py-2 text-left font-medium">本地化进度</th>
                  <th className="py-2 text-left font-medium">最后查询</th>
                </tr>
              </thead>
              <tbody>
                {tables.map((t) => (
                  <tr key={t.name} className="border-b border-border/50">
                    <td className="py-2 text-text-primary">{t.name}</td>
                    <td className="py-2 text-text-muted font-mono">{t.source}</td>
                    <td className="py-2">
                      {t.localized ? (
                        <span className="rounded bg-success/10 px-1.5 py-0.5 text-[10px] text-success">
                          已本地化
                        </span>
                      ) : (
                        <span className="rounded bg-warning/10 px-1.5 py-0.5 text-[10px] text-warning">
                          联邦查询
                        </span>
                      )}
                    </td>
                    <td className="py-2">
                      <div className="flex items-center gap-1.5">
                        <div className="h-1.5 w-16 rounded-full bg-bg-hover">
                          <div
                            className="h-1.5 rounded-full bg-accent"
                            style={{ width: `${localizationPct(t)}%` }}
                          />
                        </div>
                        <span className="text-[10px] text-text-muted">
                          {t.rows_copied.toLocaleString()}/{t.row_count.toLocaleString()}
                        </span>
                      </div>
                    </td>
                    <td className="py-2 text-text-muted text-[10px]">
                      {t.last_query_at ? new Date(t.last_query_at).toLocaleString() : '-'}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}

function StatCard({
  icon, label, value, sub,
}: {
  icon: React.ReactNode
  label: string
  value: string
  sub: string
}) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-4">
      <div className="flex items-center gap-2 text-text-muted">{icon}<span className="text-[11px]">{label}</span></div>
      <div className="mt-1 text-2xl font-semibold text-text-primary">{value}</div>
      <div className="text-[10px] text-text-muted">{sub}</div>
    </div>
  )
}

function localizationPct(t: ForeignLocalizationInfo) {
  if (t.row_count <= 0) return 0
  return Math.min(100, Math.round((t.rows_copied / t.row_count) * 100))
}
