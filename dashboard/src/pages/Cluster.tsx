import { useState, useEffect, useMemo } from 'react'
import { useQuery } from '@tanstack/react-query'
import {
  Network,
  Server,
  HardDrive,
  RefreshCw,
  Loader2,
  Save,
  CheckCircle,
  XCircle,
  AlertTriangle,
  Copy,
  PowerOff,
  RotateCcw,
} from 'lucide-react'
import { api } from '../lib/api'
import type { ClusterNode } from '../lib/api'
import { formatNumber } from '../lib/utils'
import EChart, { darkTooltip } from '../components/EChart'

/* ─── 工具函数 ─── */

function timeAgo(epochSec: number): string {
  const diff = Math.max(0, Math.floor(Date.now() / 1000 - epochSec))
  if (diff < 5) return '刚刚'
  if (diff < 60) return `${diff} 秒前`
  const mins = Math.floor(diff / 60)
  if (mins < 60) return `${mins} 分钟前`
  const hours = Math.floor(mins / 60)
  if (hours < 24) return `${hours} 小时前`
  return `${Math.floor(hours / 24)} 天前`
}

const ROLE_COLOR: Record<string, string> = {
  Leader: 'text-accent',
  Follower: 'text-success',
  Learner: 'text-warning',
}

const STATE_STYLE: Record<string, string> = {
  Serving: 'bg-success/15 text-success',
  Starting: 'bg-warning/15 text-warning',
  Draining: 'bg-warning/15 text-warning',
  Stopped: 'bg-danger/15 text-danger',
  Failed: 'bg-danger/15 text-danger',
}

/* ─── 小组件 ─── */

function StatCard({
  label,
  value,
  ok,
  hint,
}: {
  label: string
  value: string
  ok?: boolean
  hint?: string
}) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-4">
      <div className="flex items-center justify-between">
        <span className="text-xs text-text-muted">{label}</span>
        {ok !== undefined &&
          (ok ? (
            <CheckCircle className="h-4 w-4 text-success" />
          ) : (
            <XCircle className="h-4 w-4 text-text-muted" />
          ))}
      </div>
      <p
        className={`mt-2 text-lg font-semibold ${
          ok === true
            ? 'text-success'
            : ok === false
              ? 'text-danger'
              : 'text-text-primary'
        }`}
      >
        {value}
      </p>
      {hint && <p className="mt-1 text-[11px] text-text-muted">{hint}</p>}
    </div>
  )
}

function StateBadge({ state }: { state: string }) {
  const cls = STATE_STYLE[state] || 'bg-bg-hover text-text-muted'
  return (
    <span className={`rounded px-1.5 py-0.5 text-[11px] font-medium ${cls}`}>
      {state}
    </span>
  )
}

function RoleLabel({ role }: { role: string }) {
  const color = ROLE_COLOR[role] || 'text-text-secondary'
  return <span className={`text-xs font-medium ${color}`}>{role}</span>
}

/* ═══════════════════════════════════════════════════════════════
   主页面
   ═══════════════════════════════════════════════════════════════ */

type TabKey = 'topology' | 'config' | 'ops'

const TABS: { key: TabKey; label: string }[] = [
  { key: 'topology', label: '拓扑总览' },
  { key: 'config', label: '集群配置' },
  { key: 'ops', label: '运维操作' },
]

export default function Cluster() {
  const [activeTab, setActiveTab] = useState<TabKey>('topology')

  // 配置 Tab 独立状态（避免自动刷新覆盖用户编辑）
  const [fullConfig, setFullConfig] = useState<any>(null)
  const [clusterCfg, setClusterCfg] = useState<any>(null)
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [configResult, setConfigResult] = useState<any>(null)

  // 运维 Tab 状态
  const [scaleTarget, setScaleTarget] = useState('')
  const [drainNodeId, setDrainNodeId] = useState('')
  const [backupPath, setBackupPath] = useState('')
  const [restorePath, setRestorePath] = useState('')
  const [opsMsg, setOpsMsg] = useState('')

  /* ─── 数据加载（plan31 3.3：服务端状态走 useQuery；拓扑 5s 自动刷新） ─── */

  const clusterQuery = useQuery({
    queryKey: ['cluster-info'],
    queryFn: () => Promise.all([api.getCluster(), api.getClusterNodes()]).then(([c, n]) => ({
      info: c.data,
      nodes: n.data,
    })),
    refetchInterval: 5000,
  })
  const configQuery = useQuery({
    queryKey: ['config'],
    queryFn: () => api.getConfig().then((r) => r.data.config),
    // 配置不自动刷新，避免覆盖编辑中的表单
  })

  // 共享状态（拓扑 + 节点）—— 派生自 clusterQuery
  const clusterInfo = clusterQuery.data?.info ?? null
  const nodes = clusterQuery.data?.nodes ?? null
  const sharedLoading = clusterQuery.isPending
  const sharedError = clusterQuery.error?.message || ''
  const configLoading = configQuery.isPending

  // 节点请求量图（ECharts 第二波）：leader 紫 / follower 蓝 / 其他灰，非 serving α 降半
  const nodeReqOption = useMemo(() => {
    const all = (nodes?.all ?? []) as ClusterNode[]
    const colorFor = (n: ClusterNode) => {
      const base =
        n.role === 'Leader' ? '#7c5cff' : n.role === 'Follower' ? '#4dabf7' : '#9494b8'
      return n.state === 'Serving' || n.state === 'serving' ? base : `${base}66`
    }
    return {
      grid: { left: 8, right: 16, top: 10, bottom: 24, containLabel: true },
      tooltip: {
        ...darkTooltip,
        trigger: 'item' as const,
        formatter: (p: any) => {
          const n = all[p.dataIndex]
          if (!n) return ''
          const hb = n.last_heartbeat
            ? new Date(n.last_heartbeat > 1e12 ? n.last_heartbeat : n.last_heartbeat * 1000).toLocaleTimeString()
            : '—'
          return `节点 ${n.node_id}（${n.role} / ${n.state}）<br/>请求量 ${n.request_count.toLocaleString()}<br/>最近心跳 ${hb}`
        },
      },
      xAxis: {
        type: 'value' as const,
        axisLabel: { color: '#6a6a8a', fontSize: 10 },
        splitLine: { lineStyle: { color: 'rgba(42,42,68,0.5)' } },
      },
      yAxis: {
        type: 'category' as const,
        data: all.map((n) => `节点 ${n.node_id}`),
        axisLine: { lineStyle: { color: '#2a2a44' } },
        axisLabel: { color: '#9494b8', fontSize: 10 },
      },
      series: [
        {
          type: 'bar' as const,
          barMaxWidth: 16,
          data: all.map((n) => ({ value: n.request_count, itemStyle: { color: colorFor(n) } })),
        },
      ],
    }
  }, [nodes])

  // 配置回填（返回/手动刷新时同步到本地编辑态）
  useEffect(() => {
    if (configQuery.data) {
      setFullConfig(configQuery.data)
      setClusterCfg(configQuery.data?.cluster ?? {})
    }
  }, [configQuery.data])

  function loadShared() {
    clusterQuery.refetch()
  }
  function loadConfig() {
    configQuery.refetch()
  }
  /* ─── 配置保存 ─── */

  async function saveConfig() {
    if (!fullConfig) return
    setSaving(true)
    setSaved(false)
    setConfigResult(null)
    try {
      // PUT /api/config 是全量替换（admin/config.rs:106 from_value<PksConfig>），
      // 因此必须把 cluster 段塞回完整配置一起提交。
      const merged = { ...fullConfig, cluster: clusterCfg }
      const resp = await api.putConfig(merged, true)
      setConfigResult(resp.data)
      setFullConfig(merged)
      setSaved(true)
      setTimeout(() => setSaved(false), 4000)
    } catch (e: any) {
      setConfigResult({ applied: false, error: e.message })
    } finally {
      setSaving(false)
    }
  }

  /* ─── 运维操作 ─── */

  async function handleScale() {
    setOpsMsg('')
    const t = Number(scaleTarget)
    if (!Number.isFinite(t) || t < 1) {
      setOpsMsg('target 须为正整数')
      return
    }
    try {
      const resp = await api.clusterScale(t)
      setOpsMsg(resp.data.message)
      setScaleTarget('')
      loadShared()
    } catch (e: any) {
      setOpsMsg(e.message)
    }
  }

  async function handleDrain() {
    setOpsMsg('')
    const nid = Number(drainNodeId)
    if (!Number.isFinite(nid) || nid < 1) {
      setOpsMsg('请选择要排水的节点')
      return
    }
    if (!window.confirm(`确定要排水节点 ${nid} 吗？数据将迁移至其他节点。`)) return
    try {
      const resp = await api.clusterDrain(nid)
      setOpsMsg(resp.data.message)
      setDrainNodeId('')
      loadShared()
    } catch (e: any) {
      setOpsMsg(e.message)
    }
  }

  async function handleBackup() {
    setOpsMsg('')
    if (!backupPath.trim()) {
      setOpsMsg('请输入备份路径')
      return
    }
    try {
      const resp = await api.clusterBackup(backupPath.trim())
      setOpsMsg(resp.data.message)
    } catch (e: any) {
      setOpsMsg(e.message)
    }
  }

  async function handleRestore() {
    setOpsMsg('')
    if (!restorePath.trim()) {
      setOpsMsg('请输入恢复路径')
      return
    }
    if (
      !window.confirm(
        '恢复操作将覆盖当前集群状态，是否继续？',
      )
    )
      return
    try {
      const resp = await api.clusterRestore(restorePath.trim())
      setOpsMsg(resp.data.message)
      loadShared()
    } catch (e: any) {
      setOpsMsg(e.message)
    }
  }

  /* ─── 配置字段变更辅助 ─── */

  function updateCluster(field: string, value: any) {
    setClusterCfg((prev: any) => ({ ...(prev ?? {}), [field]: value }))
  }

  /* ─── 渲染守卫 ─── */

  if (sharedLoading && !clusterInfo) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
      </div>
    )
  }

  const isDistributed = clusterInfo?.enabled ?? false

  return (
    <div className="animate-fade-in space-y-4">
      {/* 头部 */}
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Network className="h-5 w-5 text-accent" />
          集群管理
        </h1>
        <div className="flex gap-2">
          <button
            onClick={loadShared}
            className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
          >
            <RefreshCw className="h-3 w-3" />
            刷新
          </button>
        </div>
      </div>

      {/* Tab 切换 */}
      <div className="flex gap-1 rounded-lg border border-border bg-bg-card p-1">
        {TABS.map((tab) => (
          <button
            key={tab.key}
            onClick={() => setActiveTab(tab.key)}
            className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
              activeTab === tab.key
                ? 'bg-accent text-white'
                : 'text-text-secondary hover:text-text-primary'
            }`}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {/* 错误提示（共享） */}
      {sharedError && activeTab !== 'config' && (
        <p className="text-sm text-danger">{sharedError}</p>
      )}

      {/* ═══ Tab 1：拓扑总览 ═══ */}
      {activeTab === 'topology' && (
        <div className="space-y-4">
          {!isDistributed && (
            <div className="flex items-center gap-2 rounded-xl border border-warning/30 bg-warning/5 p-4 text-xs text-warning">
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span>
                分布式模式未启用。请在
                <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">pks.toml</code>
                中配置
                <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">[cluster]</code>
                段后重启生效。
              </span>
            </div>
          )}

          {/* 状态卡 */}
          <div className="grid grid-cols-3 gap-4">
            <StatCard
              label="分布式"
              value={isDistributed ? '已启用' : '未启用'}
              ok={isDistributed}
            />
            <StatCard
              label="模式"
              value={
                fullConfig?.cluster?.mode
                  ? fullConfig.cluster.mode === 'disaggregated'
                    ? '存算分离'
                    : '存算一体'
                  : '-'
              }
            />
            <StatCard
              label="角色"
              value={clusterInfo?.role ?? '-'}
              ok={clusterInfo?.is_leader}
              hint={clusterInfo?.is_single_node ? '单节点' : undefined}
            />
            <StatCard
              label="当前 Term"
              value={String(clusterInfo?.current_term ?? '-')}
            />
            <StatCard
              label="提交索引"
              value={String(clusterInfo?.commit_index ?? '-')}
            />
            <StatCard
              label="Peer 数"
              value={String(clusterInfo?.peer_count ?? 0)}
              hint={clusterInfo?.read_mode ? `读模式 ${clusterInfo.read_mode}` : undefined}
            />
          </div>

          {/* 节点请求量图（ECharts 第二波）：role 着色，单节点形态也渲染（1 条） */}
          {(nodes?.all ?? []).length > 0 && (
            <div className="rounded-xl border border-border bg-bg-card p-3">
              <h2 className="mb-1 text-xs font-medium text-text-secondary">
                节点请求量（条色 = 角色色调，α 标记 = 非 serving 态）
              </h2>
              <EChart option={nodeReqOption} height={200} />
            </div>
          )}

          {/* 节点表格 */}
          <div className="rounded-xl border border-border bg-bg-card">
            <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
              <h2 className="text-sm font-medium text-text-primary">
                节点列表
              </h2>
              <div className="flex items-center gap-3 text-xs text-text-muted">
                <span>
                  serving{' '}
                  <span className="font-mono text-text-secondary">
                    {nodes?.serving_count ?? 0}
                  </span>
                </span>
                <span>
                  target{' '}
                  <span className="font-mono text-text-secondary">
                    {nodes?.target_count ?? 0}
                  </span>
                </span>
                <span>
                  总计{' '}
                  <span className="font-mono text-text-secondary">
                    {nodes?.all?.length ?? 0}
                  </span>
                </span>
              </div>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full text-xs">
                <thead>
                  <tr className="border-b border-border text-text-muted">
                    <th className="px-3 py-2 text-left font-medium">ID</th>
                    <th className="px-3 py-2 text-left font-medium">RPC 地址</th>
                    <th className="px-3 py-2 text-left font-medium">角色</th>
                    <th className="px-3 py-2 text-left font-medium">状态</th>
                    <th className="px-3 py-2 text-right font-medium">请求数</th>
                    <th className="px-3 py-2 text-right font-medium">最后心跳</th>
                  </tr>
                </thead>
                <tbody>
                  {(nodes?.all ?? []).length === 0 ? (
                    <tr>
                      <td
                        colSpan={6}
                        className="px-3 py-8 text-center text-text-muted"
                      >
                        {isDistributed
                          ? '暂无节点信息'
                          : '集群未启用，节点信息不可用'}
                      </td>
                    </tr>
                  ) : (
                    (nodes?.all ?? []).map((node: ClusterNode) => (
                      <tr
                        key={node.node_id}
                        className="border-b border-border/50 hover:bg-bg-hover"
                      >
                        <td className="px-3 py-2 font-mono text-text-primary">
                          {node.node_id}
                        </td>
                        <td className="px-3 py-2">
                          <code className="rounded bg-bg-panel px-1 py-0.5 text-text-secondary">
                            {node.rpc_addr}
                          </code>
                        </td>
                        <td className="px-3 py-2">
                          <RoleLabel role={node.role} />
                        </td>
                        <td className="px-3 py-2">
                          <StateBadge state={node.state} />
                        </td>
                        <td className="px-3 py-2 text-right font-mono text-text-secondary">
                          {formatNumber(node.request_count)}
                        </td>
                        <td className="px-3 py-2 text-right text-text-muted">
                          {timeAgo(node.last_heartbeat)}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {/* ═══ Tab 2：集群配置 ═══ */}
      {activeTab === 'config' && (
        <div className="space-y-4">
          {configLoading && (
            <div className="flex items-center justify-center py-8">
              <Loader2 className="h-5 w-5 animate-spin text-text-muted" />
            </div>
          )}

          {!configLoading && fullConfig && (
            <>
              {/* 启动期拓扑（只读） */}
              <div className="rounded-xl border border-border bg-bg-card">
                <div className="border-b border-border px-4 py-2.5">
                  <h2 className="text-sm font-medium text-text-primary">
                    启动期拓扑（只读）
                  </h2>
                  <p className="text-[11px] text-text-muted">
                    local_id 与 nodes 属于启动配置，修改需重启数据库。请在
                    <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">pks.toml</code>
                    中调整。
                  </p>
                </div>
                <div className="p-4 space-y-3">
                  <div className="flex items-center justify-between">
                    <span className="text-xs text-text-muted">local_id</span>
                    <span className="font-mono text-xs text-text-secondary">
                      {clusterCfg?.local_id ?? fullConfig?.cluster?.local_id ?? '-'}
                    </span>
                  </div>
                  <div className="overflow-x-auto">
                    <table className="w-full text-xs">
                      <thead>
                        <tr className="border-b border-border text-text-muted">
                          <th className="px-2 py-1.5 text-left font-medium">节点 ID</th>
                          <th className="px-2 py-1.5 text-left font-medium">RPC 地址</th>
                          <th className="px-2 py-1.5 text-left font-medium">机架 ID</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(clusterCfg?.nodes ?? fullConfig?.cluster?.nodes ?? []).length === 0 ? (
                          <tr>
                            <td
                              colSpan={3}
                              className="px-2 py-4 text-center text-text-muted"
                            >
                              未配置节点（单节点模式）
                            </td>
                          </tr>
                        ) : (
                          (clusterCfg?.nodes ?? fullConfig?.cluster?.nodes ?? []).map(
                            (node: any, idx: number) => (
                              <tr
                                key={idx}
                                className="border-b border-border/50"
                              >
                                <td className="px-2 py-1.5 font-mono">
                                  {node.id}
                                </td>
                                <td className="px-2 py-1.5">
                                  <code className="rounded bg-bg-panel px-1 py-0.5">
                                    {node.rpc_addr}
                                  </code>
                                </td>
                                <td className="px-2 py-1.5 text-text-muted">
                                  {node.rack_id || '-'}
                                </td>
                              </tr>
                            ),
                          )
                        )}
                      </tbody>
                    </table>
                  </div>
                </div>
              </div>

              {/* A 类：运行时可热切换（读写侧开关，原子生效） */}
              <div className="rounded-xl border border-border bg-bg-card">
                <div className="border-b border-border px-4 py-2.5">
                  <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                    运行时可热切换
                    <span className="rounded bg-success/15 px-1.5 py-px text-[10px] font-normal text-success">
                      A 类 · 即时生效
                    </span>
                  </h2>
                  <p className="text-[11px] text-text-muted">
                    auto_split / auto_scale 为运行时原子开关（AtomicBool），阈值原子热调。
                    需分布式编译（--features distributed）且集群已启用；否则仅写入 pks.toml，重启生效。
                  </p>
                </div>
                <div className="p-4 space-y-3">
                  {/* auto_split */}
                  <ConfigRow label="auto_split（自动分片分裂）">
                    <Toggle
                      value={!!clusterCfg?.auto_split}
                      onChange={(v) => updateCluster('auto_split', v)}
                    />
                  </ConfigRow>

                  {/* auto_split_threshold */}
                  <ConfigRow label="auto_split_threshold（分裂写入阈值）">
                    <input
                      type="number"
                      min={1}
                      value={clusterCfg?.auto_split_threshold ?? 100000}
                      onChange={(e) =>
                        updateCluster(
                          'auto_split_threshold',
                          Math.max(1, Number(e.target.value)),
                        )
                      }
                      disabled={!clusterCfg?.auto_split}
                      className="w-32 rounded-lg border border-border bg-bg-panel px-2 py-1 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none disabled:opacity-40"
                    />
                  </ConfigRow>

                  {/* auto_scale */}
                  <ConfigRow label="auto_scale（自动扩缩容）">
                    <Toggle
                      value={!!clusterCfg?.auto_scale}
                      onChange={(v) => updateCluster('auto_scale', v)}
                    />
                  </ConfigRow>
                </div>
              </div>

              {/* C 类：启动期固化，重启生效 */}
              <div className="rounded-xl border border-border bg-bg-card">
                <div className="border-b border-border px-4 py-2.5">
                  <h2 className="flex items-center gap-2 text-sm font-medium text-text-primary">
                    启动配置（重启生效）
                    <span className="rounded bg-warning/15 px-1.5 py-px text-[10px] font-normal text-warning">
                      C 类 · 保存后需重启
                    </span>
                  </h2>
                  <p className="text-[11px] text-text-muted">
                    拓扑/身份/复制因子在构建期固化（无运行时 Raft 成员变更 API）；
                    cdc_enabled / compute_local_cache 为构建期注入物。
                    保存仅写入 pks.toml，重启后生效——运行时热切换请求会被后端明确拒绝（不静默吞掉）。
                  </p>
                </div>
                <div className="p-4 space-y-3">
                  {/* enabled */}
                  <ConfigRow label="enabled（分布式开关）">
                    <Toggle
                      value={!!clusterCfg?.enabled}
                      onChange={(v) => updateCluster('enabled', v)}
                    />
                  </ConfigRow>

                  {/* mode */}
                  <ConfigRow label="mode（部署模式）">
                    <select
                      value={clusterCfg?.mode ?? 'coupled'}
                      onChange={(e) =>
                        updateCluster('mode', e.target.value)
                      }
                      className="rounded-lg border border-border bg-bg-panel px-2 py-1 text-xs text-text-primary focus:border-accent focus:outline-none"
                    >
                      <option value="coupled">coupled（存算一体）</option>
                      <option value="disaggregated">
                        disaggregated（存算分离）
                      </option>
                    </select>
                  </ConfigRow>

                  {/* replication_factor */}
                  <ConfigRow label="replication_factor（复制因子）">
                    <input
                      type="number"
                      min={1}
                      value={clusterCfg?.replication_factor ?? 1}
                      onChange={(e) =>
                        updateCluster(
                          'replication_factor',
                          Math.max(1, Number(e.target.value)),
                        )
                      }
                      className="w-24 rounded-lg border border-border bg-bg-panel px-2 py-1 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none"
                    />
                  </ConfigRow>

                  {/* cdc_enabled */}
                  <ConfigRow label="cdc_enabled（变更捕获）">
                    <Toggle
                      value={!!clusterCfg?.cdc_enabled}
                      onChange={(v) => updateCluster('cdc_enabled', v)}
                    />
                  </ConfigRow>

                  {/* compute_local_cache */}
                  <ConfigRow label="compute_local_cache（计算节点本地缓存）">
                    <Toggle
                      value={!!clusterCfg?.compute_local_cache}
                      onChange={(v) =>
                        updateCluster('compute_local_cache', v)
                      }
                    />
                  </ConfigRow>
                </div>
              </div>

              {/* 操作栏 */}
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2 text-xs text-text-muted">
                  <AlertTriangle className="h-3.5 w-3.5" />
                  <span>
                    修改将写入
                    <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">pks.toml</code>
                    ；A 类即时生效，C 类重启后生效
                  </span>
                </div>
                <div className="flex gap-2">
                  <button
                    onClick={loadConfig}
                    className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
                  >
                    <RefreshCw className="h-3 w-3" />
                    重置
                  </button>
                  <button
                    onClick={saveConfig}
                    disabled={saving}
                    className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
                  >
                    {saving ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : saved ? (
                      <CheckCircle className="h-3 w-3" />
                    ) : (
                      <Save className="h-3 w-3" />
                    )}
                    {saved ? '已保存' : '保存配置'}
                  </button>
                </div>
              </div>

              {/* 保存结果 */}
              {configResult && (
                <div
                  className={`rounded-lg border px-3 py-2 text-xs ${
                    configResult.applied
                      ? 'border-success/30 bg-success/5 text-success'
                      : 'border-danger/30 bg-danger/5 text-danger'
                  }`}
                >
                  {configResult.applied ? '已应用' : '应用失败'}
                  {configResult.persisted
                    ? ' · 已落盘'
                    : configResult.persist_error
                      ? ` · 落盘失败: ${configResult.persist_error}`
                      : ''}
                </div>
              )}

              {/* 原始 JSON（便于高级用户排查） */}
              <details className="rounded-xl border border-border bg-bg-card">
                <summary className="cursor-pointer px-4 py-2 text-xs text-text-muted">
                  原始 JSON
                </summary>
                <pre className="max-h-80 overflow-auto border-t border-border p-4 font-mono text-xs text-text-secondary">
                  {JSON.stringify(fullConfig, null, 2)}
                </pre>
              </details>
            </>
          )}
        </div>
      )}

      {/* ═══ Tab 3：运维操作 ═══ */}
      {activeTab === 'ops' && (
        <div className="space-y-4">
          {!isDistributed && (
            <div className="flex items-center gap-2 rounded-xl border border-warning/30 bg-warning/5 p-4 text-xs text-warning">
              <PowerOff className="h-4 w-4 shrink-0" />
              <span>
                集群未启用，运维操作不可用。请在
                <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">pks.toml</code>
                配置
                <code className="mx-1 rounded bg-bg-panel px-1 py-0.5">[cluster]</code>
                段并重启。
              </span>
            </div>
          )}

          <div className="grid grid-cols-2 gap-4">
            {/* 扩缩容 */}
            <OpsCard
              title="扩缩容"
              desc="调整目标计算节点数（Scale Out / Scale In）"
              icon={<Server className="h-4 w-4" />}
            >
              <div className="flex items-end gap-2">
                <div className="flex-1">
                  <label className="mb-1 block text-[11px] text-text-muted">
                    target（目标节点数）
                  </label>
                  <input
                    type="number"
                    min={1}
                    value={scaleTarget}
                    onChange={(e) => setScaleTarget(e.target.value)}
                    placeholder={String(nodes?.target_count ?? 3)}
                    disabled={!isDistributed}
                    className="w-full rounded-lg border border-border bg-bg-panel px-2 py-1.5 text-right text-xs font-mono text-text-primary focus:border-accent focus:outline-none disabled:opacity-40"
                  />
                </div>
                <button
                  onClick={handleScale}
                  disabled={!isDistributed}
                  className="rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
                >
                  执行
                </button>
              </div>
              {nodes && (
                <p className="mt-2 text-[11px] text-text-muted">
                  当前 serving {nodes.serving_count} / target{' '}
                  {nodes.target_count}
                </p>
              )}
            </OpsCard>

            {/* 节点排水 */}
            <OpsCard
              title="节点排水"
              desc="优雅停止节点，迁移数据后下线"
              icon={<PowerOff className="h-4 w-4" />}
            >
              <div className="flex items-end gap-2">
                <div className="flex-1">
                  <label className="mb-1 block text-[11px] text-text-muted">
                    选择节点
                  </label>
                  <select
                    value={drainNodeId}
                    onChange={(e) => setDrainNodeId(e.target.value)}
                    disabled={!isDistributed || !nodes?.all?.length}
                    className="w-full rounded-lg border border-border bg-bg-panel px-2 py-1.5 text-xs text-text-primary focus:border-accent focus:outline-none disabled:opacity-40"
                  >
                    <option value="">-- 选择节点 --</option>
                    {(nodes?.all ?? []).map((node: ClusterNode) => (
                      <option
                        key={node.node_id}
                        value={String(node.node_id)}
                      >
                        #{node.node_id} {node.rpc_addr} ({node.state})
                      </option>
                    ))}
                  </select>
                </div>
                <button
                  onClick={handleDrain}
                  disabled={!isDistributed || !drainNodeId}
                  className="rounded-lg border border-warning bg-warning/10 px-3 py-1.5 text-xs text-warning hover:bg-warning/20 disabled:opacity-40"
                >
                  排水
                </button>
              </div>
            </OpsCard>

            {/* 集群备份 */}
            <OpsCard
              title="集群备份"
              desc="对每个 shard 做快照，写入指定目录（集群级，区别于表级备份）"
              icon={<HardDrive className="h-4 w-4" />}
            >
              <div className="flex items-end gap-2">
                <div className="flex-1">
                  <label className="mb-1 block text-[11px] text-text-muted">
                    备份目录路径
                  </label>
                  <input
                    type="text"
                    value={backupPath}
                    onChange={(e) => setBackupPath(e.target.value)}
                    placeholder="/data/backup/cluster_20260810"
                    disabled={!isDistributed}
                    className="w-full rounded-lg border border-border bg-bg-panel px-2 py-1.5 text-xs text-text-primary focus:border-accent focus:outline-none disabled:opacity-40"
                  />
                </div>
                <button
                  onClick={handleBackup}
                  disabled={!isDistributed || !backupPath.trim()}
                  className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs text-white hover:bg-accent-hover disabled:opacity-40"
                >
                  <Copy className="h-3 w-3" />
                  备份
                </button>
              </div>
              <p className="mt-2 text-[11px] text-text-muted">
                表级备份请前往
                <code
                  className="mx-1 cursor-pointer rounded bg-bg-panel px-1 py-0.5 text-accent"
                  onClick={() => {
                    // navigate handled by router parent if any; plain anchor as fallback
                    window.location.hash = '#/backup'
                  }}
                >
                  /backup
                </code>
              </p>
            </OpsCard>

            {/* 集群恢复 */}
            <OpsCard
              title="集群恢复"
              desc="从备份目录恢复集群状态（危险操作，将覆盖当前数据）"
              icon={<RotateCcw className="h-4 w-4 text-danger" />}
            >
              <div className="flex items-end gap-2">
                <div className="flex-1">
                  <label className="mb-1 block text-[11px] text-text-muted">
                    恢复目录路径
                  </label>
                  <input
                    type="text"
                    value={restorePath}
                    onChange={(e) => setRestorePath(e.target.value)}
                    placeholder="/data/backup/cluster_20260810"
                    disabled={!isDistributed}
                    className="w-full rounded-lg border border-border bg-bg-panel px-2 py-1.5 text-xs text-text-primary focus:border-accent focus:outline-none disabled:opacity-40"
                  />
                </div>
                <button
                  onClick={handleRestore}
                  disabled={!isDistributed || !restorePath.trim()}
                  className="flex items-center gap-1.5 rounded-lg border border-danger bg-danger/10 px-3 py-1.5 text-xs text-danger hover:bg-danger/20 disabled:opacity-40"
                >
                  <AlertTriangle className="h-3 w-3" />
                  恢复
                </button>
              </div>
            </OpsCard>
          </div>

          {/* 运维操作反馈 */}
          {opsMsg && (
            <div
              className={`rounded-lg border px-3 py-2 text-xs ${
                opsMsg.includes('失败') || opsMsg.includes('错误')
                  ? 'border-danger/30 bg-danger/5 text-danger'
                  : 'border-success/30 bg-success/5 text-success'
              }`}
            >
              {opsMsg}
            </div>
          )}
        </div>
      )}
    </div>
  )
}

/* ─── 配置行组件 ─── */

function ConfigRow({
  label,
  children,
}: {
  label: string
  children: React.ReactNode
}) {
  return (
    <div className="flex items-center justify-between gap-4 border-b border-border/50 py-2 last:border-0">
      <span className="text-xs text-text-muted">{label}</span>
      <div className="shrink-0">{children}</div>
    </div>
  )
}

function Toggle({
  value,
  onChange,
}: {
  value: boolean
  onChange: (v: boolean) => void
}) {
  return (
    <button
      type="button"
      onClick={() => onChange(!value)}
      className={`rounded px-2 py-0.5 text-xs transition-colors ${
        value
          ? 'bg-success/20 text-success'
          : 'bg-bg-hover text-text-muted'
      }`}
    >
      {value ? 'ON' : 'OFF'}
    </button>
  )
}

/* ─── 运维操作卡片 ─── */

function OpsCard({
  title,
  desc,
  icon,
  children,
}: {
  title: string
  desc: string
  icon: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <div className="rounded-xl border border-border bg-bg-card p-5">
      <div className="mb-3 flex items-center gap-2 text-text-primary">
        {icon}
        <h3 className="text-sm font-medium">{title}</h3>
      </div>
      <p className="mb-3 text-[11px] text-text-muted">{desc}</p>
      {children}
    </div>
  )
}
