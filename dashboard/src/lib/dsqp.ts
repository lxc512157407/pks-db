/**
 * DSQP 通道 — 76 个 DSQP 操作的类型化封装
 *
 * 所有操作通过 POST /dsqp（JSON-RPC 2.0 tools/call）执行。
 * 详见 `docs/AUDIT-SOP.md` 与 `plans/dashboard.md`。
 */

interface JsonRpcResponse {
  jsonrpc: '2.0'
  id: number | null
  result?: { content: Array<{ type: string; text: string }>; isError: boolean }
  error?: { code: number; message: string }
}

let requestId = 0

function nextId(): number {
  return ++requestId
}

async function callTool<T = any>(name: string, args: Record<string, any> = {}): Promise<T> {
  const base = import.meta.env.VITE_API_BASE || ''
  const key = localStorage.getItem('pks_api_key') || ''

  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
  }
  if (key) headers['Authorization'] = `Bearer ${key}`

  const resp = await fetch(`${base}/dsqp`, {
    method: 'POST',
    headers,
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: nextId(),
      method: 'tools/call',
      params: { name, arguments: args },
    }),
  })

  if (resp.status === 401) throw new Error('未授权：请在设置中配置 API Key')
  const data: JsonRpcResponse = await resp.json().catch(() => ({} as any))
  if (data.error) throw new Error(data.error.message)
  const text = data.result?.content?.[0]?.text
  if (data.result?.isError) throw new Error(text || 'Tool returned error')
  if (!text) return null as T
  try {
    return JSON.parse(text) as T
  } catch {
    return text as T
  }
}

/**
 * DSQP 业务操作 — 全部走 /dsqp
 */
export const db = {
  // 表管理
  listTables: () => callTool<{ tables: string[] }>('list_tables'),
  createTable: (table_name: string, fields: any[]) =>
    callTool('create_table', { table_name, fields }),
  dropTable: (table: string) =>
    callTool('admin', { action: 'drop_table', table }),

  // CRUD
  select: (table: string, opts?: { limit?: number; offset?: number; filters?: Record<string, any> }) =>
    callTool('dsqp_execute', {
      operation: 'query',
      table,
      limit: opts?.limit ?? 20,
      offset: opts?.offset ?? 0,
      filters: opts?.filters,
    }),
  insert: (table: string, data: any) =>
    callTool('dsqp_execute', { operation: 'insert', table, data }),
  update: (table: string, data: any, filters: Record<string, any>) =>
    callTool('dsqp_execute', { operation: 'update', table, data, filters }),
  delete: (table: string, filters: Record<string, any>) =>
    callTool('dsqp_execute', { operation: 'delete', table, filters }),

  // 向量
  vectorSearch: (table: string, vector: number[], topK = 10) =>
    callTool('search_similar', { table, query: vector, top_k: topK }),
  hybridSearch: (table: string, queryText: string, topK = 10) =>
    callTool('dsqp_execute', { operation: 'query', table, query_text: queryText, top_k: topK }),

  // 记忆
  remember: (table: string, content: string) =>
    callTool('insert_and_remember', { table, data: { content } }),
  recall: (table: string, queryText: string, topK = 5) =>
    callTool('dsqp_execute', { operation: 'query', table, query_text: queryText, top_k: topK }),

  // 图谱
  graphQueryEdge: (table: string, src: string) =>
    callTool('dsqp_execute', { operation: 'graph', table, src }),
  graphShortestPath: (table: string, src: string, dst: string) =>
    callTool('dsqp_execute', { operation: 'graph', table, src, dst, mode: 'shortest_path' }),

  // 统计
  getStats: () => callTool('get_stats'),

  // 备份恢复
  admin: (action: string, path: string) =>
    callTool('admin', { action, path }),

  // 事务
  dsqp: (operation: string, args?: Record<string, any>) =>
    callTool('dsqp_execute', { operation, ...args }),

  // 索引维护 / Embedding
  actuate: (action: string, args?: Record<string, any>) =>
    callTool('dsqp_execute', { operation: 'actuate', action, ...args }),

  // 通用：执行任意 JSON-RPC 调用（供查询编辑器使用）
  rawCall: (name: string, args: Record<string, any>) => callTool(name, args),
}
