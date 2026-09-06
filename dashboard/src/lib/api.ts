/**
 * API 客户端 — 复用 pks-db 现有 HTTP 端点
 *
 * 通道 1：POST /dsqp   — JSON-RPC 2.0 tools/call 协议（已拆分为 `dsqp.ts`）
 * 通道 2：GET /api/*   — 6 个聚合只读端点
 * 通道 3：POST /sql    — SQL 兼容
 */

const BASE_URL = import.meta.env.VITE_API_BASE || ''

function getApiKey(): string {
  return localStorage.getItem('pks_api_key') || ''
}

/**
 * 会话级默认批次大小（数据导入/复制引擎单批写入行数）。
 *
 * 性能调优面板（PerformanceTuning）设置此值，后续所有 importExecute /
 * foreignCopy 调用在调用方未显式指定 batch_size 时自动注入。
 */
export const DEFAULT_BATCH_SIZE = 10_000
const BATCH_SIZE_KEY = 'pks_batch_size'

export function getBatchSize(): number {
  const v = localStorage.getItem(BATCH_SIZE_KEY)
  const n = v ? Number(v) : NaN
  return Number.isFinite(n) && n > 0 ? n : DEFAULT_BATCH_SIZE
}

export function setBatchSize(n: number): void {
  if (n > 0) localStorage.setItem(BATCH_SIZE_KEY, String(n))
}

/**
 * §十 性能调优配置（8 个参数，对应后端 MigrationTask/CopyEngine）。
 *
 * 这些值由性能调优面板（PerformanceTuning.tsx）写入 localStorage，
 * 在 importExecute / foreignCopy / migrationExecute / taskCreate 调用时
 * 自动注入，与 getBatchSize() 同模式但覆盖全部字段。
 */
export interface PerfConfig {
  batch_size: number // 单批写入行数，默认 10000
  parallelism: number // 并行度，默认 4
  buffer_mb: number // 缓冲区大小（MB），默认 64
  memory_limit_mb: number // 内存限制（MB），默认 1024
  index_strategy: 'realtime' | 'rebuild' | 'none' // 索引策略，默认 realtime
  enable_compression: boolean // 启用压缩，默认 true
  enable_vectorized_write: boolean // 启用向量化写入，默认 true
  enable_encryption: boolean // 启用数据加密，默认 false
  enable_checksum: boolean // 启用校验和，默认 false
}

export const DEFAULT_PERF_CONFIG: PerfConfig = {
  batch_size: DEFAULT_BATCH_SIZE,
  parallelism: 4,
  buffer_mb: 64,
  memory_limit_mb: 1024,
  index_strategy: 'realtime',
  enable_compression: true,
  enable_vectorized_write: true,
  enable_encryption: false,
  enable_checksum: false,
}

const PERF_KEY = 'pks_perf_config'

/** 读取性能调优配置（缺失字段回退到 DEFAULT_PERF_CONFIG）。 */
export function getPerfConfig(): PerfConfig {
  const raw = localStorage.getItem(PERF_KEY)
  if (!raw) return { ...DEFAULT_PERF_CONFIG }
  try {
    const parsed = JSON.parse(raw)
    return { ...DEFAULT_PERF_CONFIG, ...parsed }
  } catch {
    return { ...DEFAULT_PERF_CONFIG }
  }
}

/** 持久化性能调优配置。 */
export function setPerfConfig(cfg: PerfConfig): void {
  localStorage.setItem(PERF_KEY, JSON.stringify(cfg))
  // 同步旧键（向后兼容仅读 batch_size 的逻辑）
  setBatchSize(cfg.batch_size)
}

/** 返回注入到请求体的 perf 字段子集（用于 importExecute / foreignCopy 等自动注入）。 */
export function perfBody(): Partial<PerfConfig> {
  const cfg = getPerfConfig()
  return {
    batch_size: cfg.batch_size,
    parallelism: cfg.parallelism,
    buffer_mb: cfg.buffer_mb,
    memory_limit_mb: cfg.memory_limit_mb,
    index_strategy: cfg.index_strategy,
    enable_compression: cfg.enable_compression,
    enable_vectorized_write: cfg.enable_vectorized_write,
    enable_encryption: cfg.enable_encryption,
    enable_checksum: cfg.enable_checksum,
  }
}

/** 会话 token（plan31 2.1 密码登录；优先于 API Key——登录态下 Bearer 不再发）。 */
function getSessionToken(): string {
  return localStorage.getItem('pks_session') || ''
}

export function setSessionToken(token: string): void {
  if (token) localStorage.setItem('pks_session', token)
  else localStorage.removeItem('pks_session')
}

async function request<T>(path: string, options: RequestInit = {}): Promise<T> {
  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    ...options.headers as Record<string, string>,
  }
  const token = getSessionToken()
  if (token) headers['X-PKS-Session'] = token
  else {
    const key = getApiKey()
    if (key) headers['Authorization'] = `Bearer ${key}`
  }

  const resp = await fetch(`${BASE_URL}${path}`, { ...options, headers })

  if (resp.status === 401) throw new Error('未授权：请在设置中配置 API Key')
  if (!resp.ok) {
    const body = await resp.json().catch(() => ({}))
    throw new Error(body.error?.message || body.message || `HTTP ${resp.status}`)
  }
  return resp.json()
}

/// 二进制下载辅助（导出 parquet/csv/xlsx 等 Blob）。
/// 与 request() 相同的鉴权头注入，但返回 resp.blob() 而非 resp.json()。
async function requestBlob(path: string, options: RequestInit = {}): Promise<Blob> {
  const headers: Record<string, string> = {
    ...options.headers as Record<string, string>,
  }
  const token = getSessionToken()
  if (token) headers['X-PKS-Session'] = token
  else {
    const key = getApiKey()
    if (key) headers['Authorization'] = `Bearer ${key}`
  }
  const resp = await fetch(`${BASE_URL}${path}`, { ...options, headers })
  if (resp.status === 401) throw new Error('未授权：请在设置中配置 API Key')
  if (!resp.ok) {
    const body = await resp.json().catch(() => ({}))
    throw new Error(body.error?.message || body.message || `HTTP ${resp.status}`)
  }
  return resp.blob()
}

// ════════════════════════════════════════════════════════════════
//  通道 2：Admin API
// ════════════════════════════════════════════════════════════════

export interface SystemInfo {
  name: string
  version: string
  rust_version?: string
  tables: string[]
  table_count: number
  cache: { entries: number; total_hits: number }
}

export interface HealthInfo {
  status: 'healthy' | 'warning' | 'critical'
  query_count: number
  error_count: number
  error_rate: number
  avg_latency_us: number
  uptime_secs?: number
}

export interface MetricsInfo {
  query_count: number
  error_count: number
  total_latency_us: number
  avg_latency_us: number
  p50_latency_us?: number
  p95_latency_us?: number
  p99_latency_us?: number
  cache_entries: number
  cache_total_hits: number
  cache_hit_rate: number
}

export interface ApiResponse<T = any> { success: boolean; data: T; error?: string }

export interface SourceField {
  name: string
  type: string
  nullable: boolean
}

export interface FieldMappingDto {
  source_field: string
  target_field: string
  source_type: string
  target_type: string
  transform: string
  risk?: {
    type: string
    message: string
    severity: number
  }
}

export interface PreviewResponse {
  source_fields: SourceField[]
  mappings: FieldMappingDto[]
  risks: any[]
  preview_rows: any[]
  total_rows: number
}

export interface ImportSource {
  type: 'file' | 'database'
  path?: string
  format?: string
  db_type?: 'postgresql' | 'mysql' | 'sqlite'
  host?: string
  port?: number
  user?: string
  password?: string
  database?: string
  table?: string
}

export interface ImportExecuteRequest {
  file_path?: string
  format?: string
  source?: ImportSource
  target_table: string
  write_mode?: 'overwrite' | 'append' | 'upsert'
  mappings?: any[]
  batch_size?: number
}

export interface ImportStats {
  rows_copied: number
  rows_in_source: number
  rows_skipped: number
  elapsed_secs: number
  // 异步导入模式返回 task_id（同步模式不返回）
  task_id?: string
}

export interface ForeignLocalizationInfo {
  name: string
  source: string
  localized: boolean
  rows_copied: number
  row_count: number
  last_query_at?: string
  last_copy_at?: string
  /** 外部源完整 JSON（供编辑预填） */
  kind_json?: string
  /** 脱敏连接串（密码替换为 ***） */
  masked_conn_str?: string
}

export interface ForeignLocalizeRequest {
  external_table: string
  pks_table: string
  condition?: string
}

export interface ForeignQueryRequest {
  sql: string
}

/** 外部数据源测试连接请求 */
export interface ForeignTestRequest {
  type: string
  path?: string
  conn_str?: string
  schema?: string
  table?: string
}

/** 外部数据源测试连接响应 */
export interface ForeignTestResult {
  ok: boolean
  message: string
}

/** 外部数据源更新请求（PUT register） */
export interface ForeignUpdateRequest {
  source_id: string
  source_table?: string
  kind: ForeignTestRequest
}

export interface MappingTemplateDto {
  name: string
  source_type: string
  target_table: string
  mappings: any[]
  use_count: number
  last_used?: string
}

// ─── 集群管理类型（src/mcp/admin/cluster.rs） ───

export interface ClusterInfo {
  enabled: boolean
  role?: string
  is_leader?: boolean
  is_single_node?: boolean
  current_term?: number
  commit_index?: number
  next_log_index?: number
  known_leader?: string | null
  read_mode?: string
  peer_count?: number
  peers?: { id: number }[]
  message?: string
}

export interface ClusterNode {
  node_id: number
  rpc_addr: string
  role: string
  state: string
  start_ts: number
  request_count: number
  last_heartbeat: number
}

export interface ClusterNodesResp {
  serving: ClusterNode[]
  all: ClusterNode[]
  target_count: number
  serving_count: number
  message?: string
}

/** 钩子挂载只读视图（plan26 3.8：GET /api/hooks） */
export interface HooksView {
  count: number
  hooks: string[]
  mount_points: { name: string; desc: string; short_circuit: boolean }[]
  notes: string
}

/** 生效配置视图（plan26 3.1：GET /api/config/effective） */
export interface EffectiveConfigView {
  effective: Record<string, unknown>
  /** 扁平点路径键（如 "hnsw.ef_search"）→ {value, source} */
  fields: Record<string, { value: unknown; source: string }>
  instance_overrides: string[]
  table_overrides: string[]
  runtime_overrides: { field: string; effective: number; note: string }[]
  notes: string
}

/** 监控配置视图（plan26 3.5：GET /api/monitoring） */
export interface MonitoringView {
  enable_performance: boolean
  enable_cache: boolean
  enable_logging: boolean
  enable_tracing: boolean
  metrics_retention_secs: number
  histogram_percentiles: number[]
  slow_query_threshold_ms: number
  notes?: string
}

/** 慢查询记录（plan31 2.2：GET /api/queries/slow） */
export interface SlowQueryRecord {
  finished_at_ms: number
  latency_us: number
  query_type: string
  table: string
  success: boolean
  trace_id?: string | null
}

/** 慢查询日志视图（plan31 2.2） */
export interface SlowQueriesView {
  records: SlowQueryRecord[]
  count: number
  total_slow_ever: number
  slow_query_threshold_ms: number
}

/** ER 图边（plan31 2.3） */
export interface SchemaEdge {
  source: string
  target: string
  source_key: string
  target_key: string
}

/** ER 图节点字段摘要（plan31 2.3） */
export interface SchemaField {
  name: string
  type: string
  primary_key: boolean
  indexed: boolean
}

/** ER 图节点（plan31 2.3） */
export interface SchemaNode {
  table: string
  fields: SchemaField[]
}

/** ER 图视图（plan31 2.3：GET /api/schema/relations） */
export interface SchemaRelationsView {
  nodes: SchemaNode[]
  edges: SchemaEdge[]
}

/** 速率限制视图（plan26 3.4：GET /api/limits） */
export interface LimitsView {
  running: boolean
  window_secs?: number
  max_requests?: number
  max_clients?: number
  cleanup_interval_secs?: number
  client_count?: number
  notes?: string
  message?: string
}

/** WAL/攒批策略视图（plan26 3.6：GET /api/wal） */
export interface WalView {
  running: boolean
  max_batch?: number
  max_wait_ms?: number
  flush_bytes_threshold?: number
  max_size?: number
  notes?: string
  message?: string
}

/** 当前身份（plan31 2.1：/api/auth/me 与 login 响应共用）。 */
export interface MePrincipal {
  id: string
  kind: string
  roles: string[]
  tenant_id: string | null
  enabled?: boolean
}

/** 用户管理视图（plan31 2.1：GET /api/users——credentials 只给数量）。 */
export interface AdminUserView {
  user_id: string
  kind: string
  roles: string[]
  enabled: boolean
  tenant_id: string
  created_at: number
  credentials: number
}

/** 凭证视图（脱敏：无 key_hash）。 */
export interface CredentialView {
  cred_id: string
  kind: string
  expires_at: number
  created_at: number
}

export interface AdminPermissionView {
  privilege: string
  resource: string
  grantable: boolean
}

export interface AdminRoleView {
  name: string
  is_builtin: boolean
  permissions: AdminPermissionView[]
}

/** 会话管理视图（plan26 3.7：GET /api/sessions） */
export interface SessionsView {
  running: boolean
  active_count?: number
  sessions?: {
    seq: number
    principal_id: string
    created_at: number
    last_active: number
    expires_at: number
    last_auth: number
  }[]
  policy?: {
    ttl_secs: number
    max_sessions_per_principal: number
    write_freshness_window_secs: number
    schema_freshness_window_secs: number
  }
  notes?: string
  message?: string
}

/** 审计状态视图（plan26 3.9：GET /api/audit/status） */
export interface AuditStatusView {
  total: number
  retention: {
    retention_days: number
    archive_dir: string
    gc_interval_secs: number
    /** 快速检查间隔（秒）：水位达到提前触发线立即 GC，不等大周期 */
    gc_check_interval_secs?: number
    /** 提前触发系数：热表条数 ≥ max_entries × 本值即提前触发（1.0=关闭） */
    gc_trigger_ratio?: number
    /** 低水位系数：GC 后删到 max_entries × 本值（滞回防抖动） */
    gc_low_watermark_ratio?: number
    /** 审计写入 channel 容量（在途内存上限 ≈ 容量 × ~80KB/条） */
    channel_capacity?: number
    enabled: boolean
  }
  audit_enabled: boolean
  notes?: string
}

/** 审计链校验结果（plan26 3.9：POST /api/audit/verify） */
export interface AuditVerifyResult {
  chain_intact: boolean
  checked: number
  first_break?: string
  message: string
}

function getAdminKey(): string {
  return localStorage.getItem('pks_admin_key') || ''
}

export const api = {
  getInfo: () => request<ApiResponse<SystemInfo>>('/api/info'),
  getHealth: () => request<ApiResponse<HealthInfo>>('/api/health'),
  // /api/metrics 是 Prometheus 文本格式（抓取口径），Dashboard 走 JSON 兄弟端点
  getMetrics: () => request<ApiResponse<MetricsInfo>>('/api/metrics/json'),
  getConfig: () => request<ApiResponse<{ config: any; file: { path: string; exists: boolean } }>>('/api/config'),
  putConfig: (config: any, persist = false) =>
    request<ApiResponse<any>>('/api/config', {
      method: 'PUT',
      body: JSON.stringify({ config, persist }),
    }),
  reloadConfig: () => request<ApiResponse<any>>('/api/config/reload', { method: 'POST' }),
  // 配置快照导出/导入 + 三层漂移（plan26 阶段 5）
  getConfigSnapshot: () => request<ApiResponse<any>>('/api/config/snapshot'),
  postConfigSnapshot: (snapshot: any, apply: boolean) =>
    request<ApiResponse<any>>('/api/config/snapshot', {
      method: 'POST',
      body: JSON.stringify({ snapshot, apply }),
    }),
  getConfigDrift: () => request<ApiResponse<any>>('/api/config/drift'),

  // 钩子挂载只读视图（plan26 3.8）
  getHooks: () => request<ApiResponse<HooksView>>('/api/hooks'),

  // 生效配置视图（plan26 3.1：实际生效值 + 来源层）
  getEffectiveConfig: () => request<ApiResponse<EffectiveConfigView>>('/api/config/effective'),

  // 监控配置（plan26 3.5：slow_query_threshold_ms A 类热调）
  getMonitoring: () => request<ApiResponse<MonitoringView>>('/api/monitoring'),
  putMonitoring: (body: { slow_query_threshold_ms: number }) =>
    request<ApiResponse<MonitoringView>>('/api/monitoring', {
      method: 'PUT',
      body: JSON.stringify(body),
    }),

  // 慢查询日志（plan31 2.2：环形快照 + 清空；阈值与 putMonitoring 联动）
  getSlowQueries: () => request<ApiResponse<SlowQueriesView>>('/api/queries/slow'),
  clearSlowQueries: () =>
    request<ApiResponse<{ cleared: boolean }>>('/api/queries/slow', { method: 'DELETE' }),

  // ER 图（plan31 2.3：实体关系全图）
  getSchemaRelations: () => request<ApiResponse<SchemaRelationsView>>('/api/schema/relations'),

  // 速率限制（plan26 3.4：window/max_requests A 类热调）
  getLimits: () => request<ApiResponse<LimitsView>>('/api/limits'),
  putLimits: (limits: { window_secs?: number; max_requests?: number }) =>
    request<ApiResponse<LimitsView>>('/api/limits', {
      method: 'PUT',
      body: JSON.stringify(limits),
    }),

  // WAL/攒批策略（plan26 3.6：A 类热调，下一批生效，重启回落基线）
  getWal: () => request<ApiResponse<WalView>>('/api/wal'),
  putWal: (
    policy: Partial<
      Pick<
        WalView,
        'max_batch' | 'max_wait_ms' | 'flush_bytes_threshold' | 'max_size'
      >
    >,
  ) =>
    request<ApiResponse<{ policy: Partial<WalView>; message?: string }>>('/api/wal', {
      method: 'PUT',
      body: JSON.stringify(policy),
    }),

  // 会话管理（plan26 3.7：列表脱敏/seq 踢出 B 类 admin 门/清扫）
  getSessions: () => request<ApiResponse<SessionsView>>('/api/sessions'),
  sweepSessions: () =>
    request<ApiResponse<{ swept: number; active_count: number }>>('/api/sessions/sweep', {
      method: 'POST',
    }),
  kickSession: (seq: number) =>
    request<ApiResponse<{ kicked: number; message?: string }>>(`/api/sessions/${seq}`, {
      method: 'DELETE',
      // B 类操作：踢出会话需管理员凭证（PKS_SERVER_ADMIN_API_KEY）
      headers: getAdminKey() ? { 'X-Admin-Key': getAdminKey() } : undefined,
    }),

  // ── 用户/角色/认证（plan31 2.1）─────────────────────────────────────
  authLogin: (user_id: string, password: string) =>
    request<ApiResponse<{ token: string; expires_at: number; principal: MePrincipal }>>('/api/auth/login', {
      method: 'POST',
      body: JSON.stringify({ user_id, password }),
    }),
  authLogout: () =>
    request<ApiResponse<{ logged_out: boolean }>>('/api/auth/logout', { method: 'POST' }),
  authMe: () => request<ApiResponse<{ authenticated: boolean; auth_source: string; principal: MePrincipal | null }>>('/api/auth/me'),

  listUsers: () => request<ApiResponse<{ users: AdminUserView[] }>>('/api/users'),
  createUser: (body: { user_id: string; kind?: string; roles?: string[]; tenant_id?: string }) =>
    request<ApiResponse<{ user_id: string }>>('/api/users', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  updateUser: (user_id: string, body: { roles?: string[]; enabled?: boolean }) =>
    request<ApiResponse<{ user_id: string }>>(`/api/users/${encodeURIComponent(user_id)}`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  deleteUser: (user_id: string) =>
    request<ApiResponse<{ user_id: string }>>(`/api/users/${encodeURIComponent(user_id)}`, {
      method: 'DELETE',
      body: JSON.stringify({ confirm: 'yes' }),
    }),
  listCredentials: (user_id: string) =>
    request<ApiResponse<{ credentials: CredentialView[] }>>(`/api/users/${encodeURIComponent(user_id)}/credentials`),
  createCredential: (user_id: string, body: { kind: 'api_key' | 'password'; password?: string; expires_at?: number }) =>
    request<ApiResponse<{ cred_id: string; kind: string; api_key?: string }>>(`/api/users/${encodeURIComponent(user_id)}/credentials`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  deleteCredential: (user_id: string, cred_id: string) =>
    request<ApiResponse<{ revoked: string }>>(`/api/users/${encodeURIComponent(user_id)}/credentials/${encodeURIComponent(cred_id)}`, {
      method: 'DELETE',
      body: JSON.stringify({ confirm: 'yes' }),
    }),

  listRoles: () => request<ApiResponse<{ roles: AdminRoleView[] }>>('/api/roles'),
  createRole: (body: { name: string; permissions: AdminPermissionView[] }) =>
    request<ApiResponse<{ role: string }>>('/api/roles', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  updateRole: (name: string, permissions: AdminPermissionView[]) =>
    request<ApiResponse<{ role: string }>>(`/api/roles/${encodeURIComponent(name)}`, {
      method: 'PUT',
      body: JSON.stringify({ permissions }),
    }),
  deleteRole: (name: string) =>
    request<ApiResponse<{ dropped: string }>>(`/api/roles/${encodeURIComponent(name)}`, {
      method: 'DELETE',
      body: JSON.stringify({ confirm: 'yes' }),
    }),

  // 审计状态与链校验（plan26 3.9：retention 构建期只读 + SM3 链完整性）
  getAuditStatus: () => request<ApiResponse<AuditStatusView>>('/api/audit/status'),
  verifyAuditChain: () =>
    request<ApiResponse<AuditVerifyResult>>('/api/audit/verify', { method: 'POST' }),

  // GPU
  getGpu: () => request<ApiResponse<any>>('/api/gpu'),
  setGpuThresholds: (thresholds: Record<string, number>) =>
    request<ApiResponse<any>>('/api/gpu/thresholds', { method: 'PUT', body: JSON.stringify(thresholds) }),

  // 国密
  getCrypto: () => request<ApiResponse<any>>('/api/crypto'),
  getSm9: () => request<ApiResponse<any>>('/api/crypto/sm9'),
  sm3Hash: (input: string) =>
    request<ApiResponse<any>>('/api/crypto/sm3', { method: 'POST', body: JSON.stringify({ input }) }),
  sm4Encrypt: (plaintext: string, key: string) =>
    request<ApiResponse<any>>('/api/crypto/sm4', { method: 'POST', body: JSON.stringify({ plaintext, key }) }),
  sm2Sign: (message: string) =>
    request<ApiResponse<any>>('/api/crypto/sm2', { method: 'POST', body: JSON.stringify({ message }) }),

  // 集群管理（分布式形态）
  // 后端源码位置：src/mcp/admin/cluster.rs（6 个端点均已存在）
  getCluster: () => request<ApiResponse<ClusterInfo>>('/api/cluster'),
  getClusterNodes: () => request<ApiResponse<ClusterNodesResp>>('/api/cluster/nodes'),
  // ⚠️ scale 请求体字段为 `target`（非文档所写 target_count，按后端 cluster.rs:149 实际为准）
  clusterScale: (target: number) =>
    request<ApiResponse<{ target: number; message: string }>>('/api/cluster/scale', {
      method: 'POST',
      body: JSON.stringify({ target }),
    }),
  clusterDrain: (node_id: number) =>
    request<ApiResponse<{ node_id: number; message: string }>>('/api/cluster/drain', {
      method: 'POST',
      body: JSON.stringify({ node_id }),
    }),
  clusterBackup: (path: string) =>
    request<ApiResponse<{ path: string; message: string }>>('/api/cluster/backup', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }),
  clusterRestore: (path: string) =>
    request<ApiResponse<{ path: string; message: string }>>('/api/cluster/restore', {
      method: 'POST',
      body: JSON.stringify({ path }),
    }),

  // CryptoGuard 签名开关运行时切换
  cryptoSignToggle: (enabled: boolean) =>
    request<ApiResponse<any>>('/api/crypto/sign', {
      method: 'PUT',
      body: JSON.stringify({ enabled }),
    }),
  // 加密凭据环境变量状态（只读）
  cryptoEnvStatus: () => request<ApiResponse<any>>('/api/crypto/env'),
  // 服务端启动环境变量配置状态（plan26 4.3，只读 bool）
  getSystemEnv: () => request<ApiResponse<any>>('/api/system/env'),

  // 数据导入（Phase 2）
  importPreview: (data: { file_path?: string; format?: string; source?: ImportSource; target_table: string }) =>
    request<ApiResponse<PreviewResponse>>('/api/import/preview', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  importExecute: (data: ImportExecuteRequest) =>
    request<ApiResponse<ImportStats>>('/api/import/execute', {
      method: 'POST',
      body: JSON.stringify({ ...perfBody(), ...data }),
    }),

  // 联邦查询 / 本地化（Phase 3）
  foreignLocalize: (data: ForeignLocalizeRequest) =>
    request<ApiResponse<ImportStats>>('/api/foreign/localize', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  foreignQuery: (data: ForeignQueryRequest) =>
    request<ApiResponse<{ rows: any[] }>>('/api/foreign/query', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  foreignStats: () => request<ApiResponse<{ tables: ForeignLocalizationInfo[] }>>('/api/foreign/stats'),

  // 数据导出（Phase 2）
  exportTable: (table: string, format?: string, limit?: number, compression?: string) => {
    const params = new URLSearchParams({
      table,
      format: format || 'csv',
      limit: String(limit || 100000),
      compression: compression || 'zstd',
    })
    return requestBlob(`/api/export/table?${params}`, {
      headers: { 'Accept': 'application/octet-stream' },
    }).then((blob) => {
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `${table}.${format || 'csv'}`
      a.click()
      URL.revokeObjectURL(url)
      return true
    })
  },
  exportQuery: (sql: string, format?: string, compression?: string) =>
    requestBlob('/api/export/query', {
      method: 'POST',
      body: JSON.stringify({ sql, format: format || 'csv', compression: compression || 'zstd' }),
      headers: { 'Accept': 'application/octet-stream' },
    }).then((blob) => {
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = `query_result.${format || 'csv'}`
      a.click()
      URL.revokeObjectURL(url)
      return true
    }),
  importUpload: (file: File, format?: string) => {
    const fd = new FormData()
    fd.append('file', file)
    const params = new URLSearchParams()
    if (format) params.set('format', format)
    const url = `/api/import/upload?${params.toString()}`
    return fetch(url, {
      method: 'POST',
      body: fd,
      headers: getApiKey() ? { Authorization: `Bearer ${getApiKey()}` } : undefined,
    }).then(async (r) => {
      if (!r.ok) {
        const body = await r.json().catch(() => ({}))
        throw new Error(body.error?.message || body.message || `HTTP ${r.status}`)
      }
      return r.json()
    })
  },

  foreignRegister: (data: { source_id: string; source_table: string; kind: any }) =>
    request<ApiResponse<any>>('/api/foreign/register', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  foreignTest: (data: ForeignTestRequest) =>
    request<ApiResponse<ForeignTestResult>>('/api/foreign/test', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  foreignUpdate: (data: ForeignUpdateRequest) =>
    request<ApiResponse<any>>('/api/foreign/register', {
      method: 'PUT',
      body: JSON.stringify(data),
    }),
  foreignCopy: (data: { external_table: string; target_table: string; condition?: string; write_mode?: string }) =>
    request<ApiResponse<any>>('/api/foreign/copy', {
      method: 'POST',
      body: JSON.stringify({ ...perfBody(), ...data }),
    }),
  foreignUnregister: (source_id: string) =>
    request<ApiResponse<any>>('/api/foreign/unregister', {
      method: 'POST',
      body: JSON.stringify({ source_id }),
    }),

  // 映射模板（Phase 2-5）
  templateSave: (data: MappingTemplateDto) =>
    request<ApiResponse<any>>('/api/mapping/templates/save', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  templateList: () => request<ApiResponse<{ templates: MappingTemplateDto[] }>>('/api/mapping/templates'),
  templateLoad: (name: string) =>
    request<ApiResponse<MappingTemplateDto>>(`/api/mapping/templates/load?name=${encodeURIComponent(name)}`),
  templateDelete: (name: string) =>
    request<ApiResponse<any>>(`/api/mapping/templates/delete?name=${encodeURIComponent(name)}`, {
      method: 'DELETE',
    }),
  templateUse: (name: string) =>
    request<ApiResponse<any>>(`/api/mapping/templates/use?name=${encodeURIComponent(name)}`, {
      method: 'POST',
    }),

  // 迁移任务管理（Plan3 五）
  taskCreate: (data: { name: string; source: string; target: string; write_mode?: string; condition?: string } & Partial<PerfConfig>) =>
    request<ApiResponse<{ task_id: string; created: boolean }>>('/api/migration/tasks/create', {
      method: 'POST',
      body: JSON.stringify({ ...perfBody(), ...data }),
    }),
  taskList: () => request<ApiResponse<{ tasks: any[] }>>('/api/migration/tasks'),
  taskDetail: (task_id: string) =>
    request<ApiResponse<{ task: any }>>(`/api/migration/tasks/detail?task_id=${encodeURIComponent(task_id)}`),
  taskStatus: (task_id: string, action: string) =>
    request<ApiResponse<any>>('/api/migration/tasks/status', {
      method: 'POST',
      body: JSON.stringify({ task_id, action }),
    }),
  taskDelete: (task_id: string) =>
    request<ApiResponse<any>>(`/api/migration/tasks/delete?task_id=${encodeURIComponent(task_id)}`, {
      method: 'DELETE',
    }),

  // 异步迁移执行（Plan3 五：spawn 后台执行，返回 task_id）
  migrationExecute: (data: {
    file_path: string
    format?: string
    target_table: string
    write_mode?: string
    name?: string
  } & Partial<PerfConfig>) =>
    request<ApiResponse<{ task_id: string; status: string }>>('/api/migration/execute', {
      method: 'POST',
      body: JSON.stringify({ ...perfBody(), ...data }),
    }),

  // 迁移后验证（Plan3 六）
  migrationVerify: (data: {
    source: { type: 'file' | 'table'; path?: string; name?: string; format?: string }
    target_table: string
    sample_size?: number
  }) =>
    request<ApiResponse<any>>('/api/migration/verify', {
      method: 'POST',
      body: JSON.stringify(data),
    }),

  // 调度规则 CRUD（Plan3 七）
  scheduleCreate: (data: {
    name: string
    cron: string
    source: string
    format?: string
    target_table: string
    write_mode?: string
    incremental?: boolean
    timestamp_field?: string
    max_retries?: number
    retry_backoff_secs?: number
    notify_url?: string
  }) =>
    request<ApiResponse<{ rule_id: string; created: boolean }>>('/api/migration/schedules', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
  scheduleList: () => request<ApiResponse<{ schedules: any[] }>>('/api/migration/schedules'),
  scheduleUpdate: (rule_id: string, data: Partial<{
    name: string
    cron: string
    source: string
    format: string
    target_table: string
    write_mode: string
    enabled: boolean
    incremental: boolean
    timestamp_field: string | null
    max_retries: number
    retry_backoff_secs: number
    notify_url: string | null
  }>) =>
    request<ApiResponse<any>>(`/api/migration/schedules?rule_id=${encodeURIComponent(rule_id)}`, {
      method: 'PUT',
      body: JSON.stringify(data),
    }),
  scheduleTrigger: (rule_id: string) =>
    request<ApiResponse<{ triggered: boolean; task_id: string; rule_id: string }>>(
      '/api/migration/schedules/trigger',
      { method: 'POST', body: JSON.stringify({ rule_id }) },
    ),
  scheduleDelete: (rule_id: string) =>
    request<ApiResponse<any>>(`/api/migration/schedules?rule_id=${encodeURIComponent(rule_id)}`, {
      method: 'DELETE',
    }),
  versionsList: (target_table: string) =>
    request<ApiResponse<{ versions: any[] }>>(`/api/migration/versions?target_table=${encodeURIComponent(target_table)}`),
  versionRollback: (version_id: string) =>
    request<ApiResponse<{ version_id: string; target_table: string; executed: boolean; message: string }>>(
      '/api/migration/versions/rollback',
      { method: 'POST', body: JSON.stringify({ version_id }) },
    ),

  // 审计日志（Plan3 九）
  auditLog: (limit?: number, table?: string) => {
    const params = new URLSearchParams()
    if (limit) params.set('limit', String(limit))
    if (table) params.set('table', table)
    const qs = params.toString()
    return request<ApiResponse<{ total: number; entries: any[] }>>(`/api/audit${qs ? '?' + qs : ''}`)
  },

  // 冷层/存储分层（02-cold-tier-object-storage）
  getStorageStats: () =>
    request<ApiResponse<any>>('/api/storage/stats'),

  testStorageConnection: (data: {
    backend: string
    endpoint?: string
    bucket?: string
    prefix?: string
    region?: string
    access_key_id?: string
    secret_access_key?: string
    allow_http?: boolean
  }) =>
    request<ApiResponse<any>>('/api/storage/test', {
      method: 'POST',
      body: JSON.stringify(data),
    }),
}

// ════════════════════════════════════════════════════════════════
//  通道 3：SQL
// ════════════════════════════════════════════════════════════════

export interface SqlResponse {
  success: boolean
  rows?: any[]
  columns?: string[]
  message?: string
  execution_time_us?: number
}

export async function executeSql(sql: string): Promise<SqlResponse> {
  return request<SqlResponse>('/sql', { method: 'POST', body: JSON.stringify({ sql }) })
}

// ════════════════════════════════════════════════════════════════
//  通道 1：DSQP（已拆分为 dsqp.ts）
// ════════════════════════════════════════════════════════════════

export { db } from './dsqp'

// ════════════════════════════════════════════════════════════════
//  认证辅助
// ════════════════════════════════════════════════════════════════

/** 设置/获取 API Key */
export function setApiKey(key: string) {
  if (key) localStorage.setItem('pks_api_key', key)
  else localStorage.removeItem('pks_api_key')
}
export function checkApiKey(): boolean {
  return !!getApiKey()
}
