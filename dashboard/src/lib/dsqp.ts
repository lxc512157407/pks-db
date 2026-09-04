/**
 * DSQP 通道 — 原生 DSQP JSON 协议（plan24 rmcp 收割后 /dsqp 唯一合法载荷形态）
 *
 * POST /dsqp body 顶层结构：{ operation, table, data, filters, ... }
 * 九类高层操作（insert|query|update|delete|transact|memory|watch|graph|actuate）
 * 由后端 route_operation 智能路由（如 query+vector → VectorSearch，query+query_text → TextSearch）。
 * 响应为 DsqpResponse JSON 信封：{ status, operation, table, data, total, error? }；
 * 失败时是 { error: { code, message } }（JSON-RPC 风格错误码壳）。
 * 详见 `docs/AUDIT-SOP.md` 与 `src/mcp/http_dsqp.rs`。
 */

interface DsqpErrorEnvelope {
  error: { code: number; message: string }
}

/** 表 schema（actuate list_tables 返回的表详情） */
export interface TableSchema {
  name: string
  fields: Array<{
    name: string
    type: string
    primary_key: boolean
    nullable: boolean
    sensitive: boolean
    hidden: boolean
    indexed: boolean
    embed: boolean
  }>
  primary_key: string | null
}

function dsqpHeaders(): Record<string, string> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  // 会话 token（plan31 2.1）优先；否则回退全局 API Key
  const token = localStorage.getItem('pks_session') || ''
  if (token) headers['X-PKS-Session'] = token
  else {
    const key = localStorage.getItem('pks_api_key') || ''
    if (key) headers['Authorization'] = `Bearer ${key}`
  }
  return headers
}

/** 原生 DSQP 调用：body 顶层无 method 字段（JSON-RPC 信封会被 -32600 拒绝）。
 *  默认解包 data 字段；keepEnvelope 保留完整信封（select 需要 total 做分页）。 */
async function dsqpPost<T = any>(body: Record<string, any>, opts?: { keepEnvelope?: boolean }): Promise<T> {
  const base = import.meta.env.VITE_API_BASE || ''
  const resp = await fetch(`${base}/dsqp`, {
    method: 'POST',
    headers: dsqpHeaders(),
    body: JSON.stringify(body),
  })
  if (resp.status === 401) throw new Error('未授权：请在设置中配置 API Key')
  const json = await resp.json().catch(() => ({} as any))
  // 两种失败壳：网关壳 { error: { code, message } } / 业务壳 { status:"error", error, error_code }
  const gatewayErr = (json as DsqpErrorEnvelope).error
  if (gatewayErr?.message) throw new Error(gatewayErr.message)
  if (json?.status === 'error') throw new Error(json.error || 'DSQP operation failed')
  if (opts?.keepEnvelope) return json as T
  return (json?.data !== undefined ? json.data : json) as T
}

/**
 * DSQP 业务操作 — 全部走 /dsqp 原生协议
 */
export const db = {
  // 表管理：list 走 /api/info（admin 面，无 DSQP 对应操作）；
  // create/drop 走 actuate（CONFIRM_REQUIRED 两段式：先无 confirm 探测，
  // 后端要求确认时带 confirm:"yes" 重发——建表/删表是用户显式动作，直接确认）
  listTables: async (): Promise<{ tables: string[] }> => {
    const base = import.meta.env.VITE_API_BASE || ''
    const resp = await fetch(`${base}/api/info`, { headers: dsqpHeaders() })
    const json = await resp.json().catch(() => ({} as any))
    return { tables: json?.data?.tables ?? [] }
  },
  // 表 schema 详情：actuate list_tables 子动作（只读，无需 confirm）。
  // 响应 { tables: [{ name, fields:[{name,type,primary_key,nullable,sensitive,hidden,indexed,embed}], primary_key }] }
  tableSchemas: (): Promise<{ tables: TableSchema[] }> =>
    dsqpPost({ operation: 'actuate', action: 'list_tables' }),
  createTable: (table_name: string, fields: any[]) =>
    dsqpPost({ operation: 'actuate', action: 'create_table', table: table_name, fields, confirm: 'yes' }),
  dropTable: (table: string) =>
    dsqpPost({ operation: 'actuate', action: 'drop_table', table, confirm: 'yes' }),

  // CRUD（query 由后端智能路由：无 vector/query_text 即普通 Select）
  // select 保留信封 { data, total }——分页需要 total（解包会丢）
  select: (table: string, opts?: { limit?: number; offset?: number; filters?: Record<string, any> }) =>
    dsqpPost<{ data: any[]; total?: number; status?: string }>({
      operation: 'query',
      table,
      limit: opts?.limit ?? 20,
      offset: opts?.offset ?? 0,
      filters: opts?.filters,
    }, { keepEnvelope: true }),
  insert: (table: string, data: any) =>
    dsqpPost({ operation: 'insert', table, data }),
  update: (table: string, data: any, filters: Record<string, any>) =>
    dsqpPost({ operation: 'update', table, data, filters }),
  delete: (table: string, filters: Record<string, any>) =>
    dsqpPost({ operation: 'delete', table, filters }),

  // 向量（query+vector → VectorSearch；query+query_text → TextSearch/混合看后端路由）
  vectorSearch: (table: string, vector: number[], topK = 10) =>
    dsqpPost({ operation: 'query', table, vector, top_k: topK }),
  hybridSearch: (table: string, queryText: string, topK = 10) =>
    dsqpPost({ operation: 'query', table, query_text: queryText, top_k: topK }),

  // 记忆（memory 路由：remember|store|recall|search|forget|delete）
  remember: (table: string, content: string) =>
    dsqpPost({ operation: 'memory', action: 'remember', table, data: { content } }),
  recall: (table: string, queryText: string, topK = 5) =>
    dsqpPost({ operation: 'memory', action: 'recall', table, query_text: queryText, top_k: topK }),

  // 图谱
  graphQueryEdge: (table: string, src: string) =>
    dsqpPost({ operation: 'graph', table, src }),
  graphShortestPath: (table: string, src: string, dst: string) =>
    dsqpPost({ operation: 'graph', table, src, dst, mode: 'shortest_path' }),

  // 统计：get_stats 无原生对应（MCP 工具），用 /api/info 系统统计近似
  getStats: async () => {
    const base = import.meta.env.VITE_API_BASE || ''
    const resp = await fetch(`${base}/api/info`, { headers: dsqpHeaders() })
    return await resp.json().catch(() => null)
  },

  // 备份恢复（admin backup|restore）
  admin: (action: string, path: string) =>
    dsqpPost({ operation: 'actuate', action, path, confirm: 'yes' }),

  // 事务（steps 直传）
  dsqp: (operation: string, args?: Record<string, any>) =>
    dsqpPost({ operation, ...args }),

  // 索引维护 / Embedding（actuate 各 action）
  actuate: (action: string, args?: Record<string, any>) =>
    dsqpPost({ operation: 'actuate', action, ...args }),

  // 通用：执行任意原生 DSQP 调用（供查询编辑器使用；body 顶层含 operation）
  rawCall: (_name: string, args: Record<string, any>) => dsqpPost(args),
}

/**
 * DSQP v1.6 分页取全量（plan42 P4 testhub 页专用，2026-09-05）：
 * 服务端已移除 legacy limit/offset（-32000 invalid_request），
 * 必须 page(1-based)/page_size；db.select 旧签名保留给存量页，不动。
 * 循环翻页直到取满 total 或短页；上限 maxRows 防失控。
 */
export async function dsqpSelectAll<T = any>(
  table: string,
  filters?: Record<string, any>,
  maxRows = 5000,
): Promise<T[]> {
  const out: T[] = []
  const pageSize = 500
  for (let page = 1; page <= 50; page++) {
    const env = await dsqpPost<{ data: T[]; total?: number }>(
      { operation: 'query', table, page, page_size: pageSize, filters },
      { keepEnvelope: true },
    )
    const rows = env?.data ?? []
    out.push(...rows)
    const total = typeof env?.total === 'number' ? env.total : out.length
    if (rows.length < pageSize || out.length >= Math.min(total, maxRows)) break
  }
  return out.slice(0, maxRows)
}
