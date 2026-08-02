/**
 * LLM 服务层 — OpenAI 兼容 + MCP 工具自动发现 + Function Calling
 *
 * 流程：
 * 1. 启动时调用 /dsqp `tools/list` 动态发现数据库工具
 * 2. 用户消息 → 发给 LLM（附带工具定义）
 * 3. LLM 返回 tool_calls → 逐个执行 DSQP → 结果回传给 LLM
 * 4. 循环直到 LLM 返回纯文本回复
 *
 * 兼容 OpenAI / 通义千问 / Moonshot / 智谱 / LocalAI / Ollama 等所有
 * OpenAI-compatible API。
 */

// ════════════════════════════════════════════════════════════════
//  配置
// ════════════════════════════════════════════════════════════════

export interface LlmConfig {
  endpoint: string
  apiKey: string
  model: string
}

const STORAGE_KEY = 'pks_llm_config'

export function getLlmConfig(): LlmConfig | null {
  const raw = localStorage.getItem(STORAGE_KEY)
  if (!raw) return null
  try {
    const cfg = JSON.parse(raw)
    if (cfg.endpoint && cfg.model) return cfg
  } catch { /* ignore */ }
  return null
}

export function setLlmConfig(cfg: LlmConfig) {
  localStorage.setItem(STORAGE_KEY, JSON.stringify(cfg))
}

export function clearLlmConfig() {
  localStorage.removeItem(STORAGE_KEY)
}

export function hasLlmConfig(): boolean {
  return !!getLlmConfig()
}

// ════════════════════════════════════════════════════════════════
//  MCP 工具动态发现
// ════════════════════════════════════════════════════════════════

interface McpTool {
  name: string
  description: string
  inputSchema: { type: string; properties: Record<string, any>; required?: string[] }
}

let cachedTools: McpTool[] | null = null

/**
 * 通过 JSON-RPC `tools/list` 动态发现数据库暴露的所有 MCP 工具。
 * 结果缓存，避免重复请求。
 */
export async function discoverTools(): Promise<McpTool[]> {
  if (cachedTools) return cachedTools

  const key = localStorage.getItem('pks_api_key') || ''
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  if (key) headers['Authorization'] = `Bearer ${key}`

  try {
    const resp = await fetch('/dsqp', {
      method: 'POST',
      headers,
      body: JSON.stringify({ jsonrpc: '2.0', id: 0, method: 'tools/list', params: {} }),
    })
    const data = await resp.json()
    if (data.result?.tools) {
      cachedTools = data.result.tools
      return cachedTools!
    }
  } catch { /* 降级到内置工具 */ }

  // 降级：内置工具清单
  cachedTools = BUILTIN_TOOLS
  return cachedTools
}

/**
 * 把 MCP 工具转换为 OpenAI Function Calling 格式
 */
export function toolsToFunctions(tools: McpTool[]) {
  return tools.map((t) => ({
    type: 'function' as const,
    function: {
      name: t.name,
      description: t.description || t.name,
      parameters: t.inputSchema || { type: 'object', properties: {} },
    },
  }))
}

// ════════════════════════════════════════════════════════════════
//  内置工具清单（MCP 不可用时的降级）
// ════════════════════════════════════════════════════════════════

const BUILTIN_TOOLS: McpTool[] = [
  {
    name: 'list_tables',
    description: '列出数据库中所有表',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'create_table',
    description: '创建新表',
    inputSchema: {
      type: 'object',
      properties: {
        table_name: { type: 'string', description: '表名' },
        fields: { type: 'array', description: '字段列表', items: { type: 'object' } },
      },
      required: ['table_name', 'fields'],
    },
  },
  {
    name: 'dsqp_execute',
    description: '执行 DSQP 操作：insert(插入) / query(查询) / update(更新) / delete(删除) / graph(图谱查询) / memory(记忆操作)',
    inputSchema: {
      type: 'object',
      properties: {
        operation: { type: 'string', enum: ['insert', 'query', 'update', 'delete', 'graph', 'memory', 'transact', 'watch'], description: '操作类型' },
        table: { type: 'string', description: '目标表名' },
        data: { type: 'object', description: '写入的数据 (insert/update)' },
        filters: { type: 'object', description: '过滤条件 (query/update/delete)' },
        limit: { type: 'number', description: '返回条数，默认10' },
        query_text: { type: 'string', description: '语义搜索文本 (query with hybrid)' },
        action: { type: 'string', description: '子操作 (memory: remember/recall/forget, graph: add_edge/query_edge/path/top_nodes)' },
      },
    },
  },
  {
    name: 'get_stats',
    description: '获取数据库统计信息（表数量、缓存命中等）',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'admin',
    description: '管理操作：backup(备份) / restore(恢复)',
    inputSchema: {
      type: 'object',
      properties: {
        action: { type: 'string', enum: ['backup', 'restore'] },
        backup_path: { type: 'string', description: '备份/恢复路径' },
      },
      required: ['action'],
    },
  },
]

// ════════════════════════════════════════════════════════════════
//  DSQP 工具执行器
// ════════════════════════════════════════════════════════════════

let rpcId = 0

export async function executeTool(name: string, args: Record<string, any>): Promise<string> {
  const key = localStorage.getItem('pks_api_key') || ''
  const headers: Record<string, string> = { 'Content-Type': 'application/json' }
  if (key) headers['Authorization'] = `Bearer ${key}`

  const resp = await fetch('/dsqp', {
    method: 'POST',
    headers,
    body: JSON.stringify({
      jsonrpc: '2.0',
      id: ++rpcId,
      method: 'tools/call',
      params: { name, arguments: args },
    }),
  })

  const data = await resp.json()

  if (data.error) return JSON.stringify({ error: data.error.message })

  // MCP 返回格式：{ result: { content: [{ type: 'text', text: '...' }] } }
  const text = data.result?.content?.[0]?.text
  if (data.result?.isError) return JSON.stringify({ error: text })
  return text || '{}'
}

// ════════════════════════════════════════════════════════════════
//  Chat 消息类型（OpenAI 格式）
// ════════════════════════════════════════════════════════════════

export interface ChatMessage {
  role: 'system' | 'user' | 'assistant' | 'tool'
  content: string | null
  tool_calls?: Array<{
    id: string
    type: 'function'
    function: { name: string; arguments: string }
  }>
  tool_call_id?: string
}

// ════════════════════════════════════════════════════════════════
//  LLM 对话主循环
// ════════════════════════════════════════════════════════════════

const SYSTEM_PROMPT = `你是 PKS-DB 智能助手，一个 AI 原生数据库的管理 Copilot。

你可以通过函数调用操作数据库：
- 查询数据（query/select）
- 管理表（create_table/list_tables）
- 向量搜索（vector search）
- 图谱查询（graph query）
- 记忆操作（remember/recall）
- 统计信息（get_stats）
- 备份恢复（backup/restore）

回答规则：
1. 用中文回答
2. 需要数据时先调用工具获取，不要猜测
3. 数据结果用简洁的表格或列表呈现
4. 对用户的模糊意图给出操作建议`

export interface CopilotEvent {
  type: 'thinking' | 'tool_call' | 'tool_result' | 'answer' | 'error'
  content: string
  toolName?: string
  toolArgs?: Record<string, any>
  toolResult?: string
}

/**
 * AI 原生对话：LLM + Function Calling 多轮循环
 *
 * @param userMessage 用户输入
 * @param history 历史消息
 * @param onEvent 流式回调
 * @returns 完整的对话历史（含 assistant 回复）
 */
export async function chatWithTools(
  userMessage: string,
  history: ChatMessage[],
  onEvent: (e: CopilotEvent) => void,
): Promise<ChatMessage[]> {
  const cfg = getLlmConfig()
  if (!cfg) throw new Error('未配置 LLM')

  const tools = await discoverTools()
  const functions = toolsToFunctions(tools)

  // 构建完整消息列表
  const messages: ChatMessage[] = [
    { role: 'system', content: SYSTEM_PROMPT },
    ...history,
    { role: 'user', content: userMessage },
  ]

  // Function Calling 循环（最多 10 轮防死循环）
  for (let round = 0; round < 10; round++) {
    onEvent({ type: 'thinking', content: round === 0 ? '正在分析...' : '继续处理...' })

    // 调用 LLM
    const llmResp = await callLlm(cfg, messages, functions)

    // 如果没有 tool_calls，说明 LLM 给出了最终回复
    if (!llmResp.tool_calls || llmResp.tool_calls.length === 0) {
      const answer = llmResp.content || '(空回复)'
      onEvent({ type: 'answer', content: answer })
      messages.push({ role: 'assistant', content: answer })
      return messages
    }

    // 有 tool_calls：记录 assistant 消息，然后逐个执行
    messages.push({
      role: 'assistant',
      content: llmResp.content,
      tool_calls: llmResp.tool_calls,
    })

    // 执行每个 tool_call
    for (const tc of llmResp.tool_calls) {
      const args = JSON.parse(tc.function.arguments || '{}')
      onEvent({
        type: 'tool_call',
        content: `调用 ${tc.function.name}`,
        toolName: tc.function.name,
        toolArgs: args,
      })

      try {
        const result = await executeTool(tc.function.name, args)
        onEvent({
          type: 'tool_result',
          content: `${tc.function.name} 完成`,
          toolName: tc.function.name,
          toolResult: result.slice(0, 500),
        })
        messages.push({
          role: 'tool',
          content: result,
          tool_call_id: tc.id,
        })
      } catch (e: any) {
        const errMsg = e.message
        onEvent({
          type: 'tool_result',
          content: `${tc.function.name} 失败: ${errMsg}`,
          toolName: tc.function.name,
          toolResult: JSON.stringify({ error: errMsg }),
        })
        messages.push({
          role: 'tool',
          content: JSON.stringify({ error: errMsg }),
          tool_call_id: tc.id,
        })
      }
    }
    // 继续下一轮，让 LLM 看到工具结果后生成回复
  }

  // 超过 10 轮
  onEvent({ type: 'error', content: '工具调用轮次超限' })
  return messages
}

// ════════════════════════════════════════════════════════════════
//  OpenAI-compatible API 调用
// ════════════════════════════════════════════════════════════════

interface LlmResponse {
  content: string | null
  tool_calls?: Array<{
    id: string
    type: 'function'
    function: { name: string; arguments: string }
  }>
}

async function callLlm(
  cfg: LlmConfig,
  messages: ChatMessage[],
  tools: any[],
): Promise<LlmResponse> {
  const endpoint = cfg.endpoint.replace(/\/$/, '')
  const url = `${endpoint}/chat/completions`

  const body: Record<string, any> = {
    model: cfg.model,
    messages,
    temperature: 0.3,
    max_tokens: 2000,
  }

  // 只在有工具时传 tools（部分模型不支持）
  if (tools.length > 0) {
    body.tools = tools
    body.tool_choice = 'auto'
  }

  const resp = await fetch(url, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Authorization: `Bearer ${cfg.apiKey}`,
    },
    body: JSON.stringify(body),
  })

  if (!resp.ok) {
    const errText = await resp.text()
    throw new Error(`LLM API ${resp.status}: ${errText.slice(0, 200)}`)
  }

  const data = await resp.json()
  const choice = data.choices?.[0]?.message

  if (!choice) throw new Error('LLM 返回空')

  return {
    content: choice.content,
    tool_calls: choice.tool_calls,
  }
}

// ════════════════════════════════════════════════════════════════
//  预设 Provider 快捷模板
// ════════════════════════════════════════════════════════════════

export const LLM_PRESETS = [
  { label: 'OpenAI', endpoint: 'https://api.openai.com/v1', model: 'gpt-4o-mini' },
  { label: '通义千问', endpoint: 'https://dashscope.aliyuncs.com/compatible-mode/v1', model: 'qwen-plus' },
  { label: 'Moonshot', endpoint: 'https://api.moonshot.cn/v1', model: 'moonshot-v1-8k' },
  { label: '智谱 GLM', endpoint: 'https://open.bigmodel.cn/api/paas/v4', model: 'glm-4-flash' },
  { label: 'DeepSeek', endpoint: 'https://api.deepseek.com/v1', model: 'deepseek-chat' },
  { label: 'Ollama (本地)', endpoint: 'http://127.0.0.1:11434/v1', model: 'qwen2.5:7b' },
  { label: 'LocalAI', endpoint: 'http://127.0.0.1:8080/v1', model: 'gpt-3.5-turbo' },
] as const
