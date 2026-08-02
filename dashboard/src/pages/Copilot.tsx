import { useState, useRef, useEffect } from 'react'
import { Send, Bot, User, Loader2, Wrench, Zap, Trash2, ArrowLeftRight } from 'lucide-react'
import { cn } from '../lib/utils'
import { hasLlmConfig, chatWithTools, executeTool, discoverTools } from '../lib/llm'
import type { ChatMessage, CopilotEvent } from '../lib/llm'

interface Message {
  id: string
  role: 'user' | 'assistant' | 'system'
  content: string
  events?: CopilotEvent[] // LLM 模式的中间步骤
}

/** 简易意图解析（降级模式） */
function parseIntent(text: string): { name: string; args: Record<string, any> } | null {
  const t = text.toLowerCase()
  if (/列出.*表|list.*table|所有表/.test(t)) return { name: 'list_tables', args: {} }
  if (/统计|stats|状态/.test(t)) return { name: 'get_stats', args: {} }

  const selectMatch = text.match(/(?:查|查询|搜索|看).*?(\w+).*?(\d+)\s*条/)
  if (selectMatch) return { name: 'dsqp_execute', args: { operation: 'query', table: selectMatch[1], limit: parseInt(selectMatch[2]) } }

  const simpleSelect = text.match(/(?:查|查看|select)\s*(\w+)/)
  if (simpleSelect) return { name: 'dsqp_execute', args: { operation: 'query', table: simpleSelect[1], limit: 10 } }

  return null
}

function summarize(_name: string, result: any): string {
  if (!result) return '操作完成（无返回数据）'
  if (result.tables) return `找到 ${result.tables.length} 张表：${result.tables.join(', ')}`
  if (result.data) return `返回 ${result.data.length} 条记录`
  if (result.status === 'ok' || result.status === 'success') return `操作成功`
  return JSON.stringify(result).slice(0, 300)
}

export default function Copilot() {
  const [messages, setMessages] = useState<Message[]>([])
  const [input, setInput] = useState('')
  const [loading, setLoading] = useState(false)
  const [mode, setMode] = useState<'auto' | 'llm' | 'rule'>('auto')
  const [toolsCount, setToolsCount] = useState(0)
  const scrollRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)

  const llmEnabled = hasLlmConfig()
  const effectiveMode = mode === 'auto' ? (llmEnabled ? 'llm' : 'rule') : mode

  // 启动时发现 MCP 工具
  useEffect(() => {
    discoverTools().then((t) => setToolsCount(t.length))
  }, [])

  // 自动滚动
  useEffect(() => {
    scrollRef.current?.scrollTo({ top: scrollRef.current.scrollHeight, behavior: 'smooth' })
  }, [messages])

  // 清空对话
  function clear() {
    setMessages([])
  }

  async function send() {
    if (!input.trim() || loading) return
    const userMsg = input.trim()
    setInput('')
    const msgId = Date.now().toString()

    // 添加用户消息
    const userMessage: Message = { id: msgId, role: 'user', content: userMsg }
    setMessages((p) => [...p, userMessage])
    setLoading(true)

    try {
      if (effectiveMode === 'llm') {
        // ── LLM 原生模式 ──
        await runLlmMode(userMsg, msgId)
      } else {
        // ── 降级规则模式 ──
        await runRuleMode(userMsg, msgId)
      }
    } catch (e: any) {
      setMessages((p) => [...p, { id: `${msgId}-err`, role: 'system', content: `错误：${e.message}` }])
    } finally {
      setLoading(false)
      inputRef.current?.focus()
    }
  }

  /** LLM 模式：Function Calling + 工具自动发现 */
  async function runLlmMode(userMsg: string, msgId: string) {
    // 构建历史消息（ChatMessage 格式）
    const history: ChatMessage[] = messages
      .filter((m) => m.role === 'user' || m.role === 'assistant')
      .map((m) => ({ role: m.role as 'user' | 'assistant', content: m.content }))

    const events: CopilotEvent[] = []
    const assistantMsg: Message = { id: `${msgId}-ai`, role: 'assistant', content: '', events: [] }

    // 先添加占位消息
    setMessages((p) => [...p, assistantMsg])

    try {
      await chatWithTools(userMsg, history, (e) => {
        events.push(e)

        if (e.type === 'answer') {
          assistantMsg.content = e.content
          assistantMsg.events = events
          setMessages((p) => p.map((m) => (m.id === assistantMsg.id ? { ...assistantMsg } : m)))
        } else {
          // 中间步骤：更新占位内容
          assistantMsg.content = e.content
          assistantMsg.events = events
          setMessages((p) => p.map((m) => (m.id === assistantMsg.id ? { ...assistantMsg, events: [...events] } : m)))
        }
      })
    } catch (e: any) {
      assistantMsg.content = `LLM 调用失败：${e.message}`
      assistantMsg.events = events
      setMessages((p) => p.map((m) => (m.id === assistantMsg.id ? { ...assistantMsg } : m)))
    }
  }

  /** 降级规则模式 */
  async function runRuleMode(userMsg: string, msgId: string) {
    const intent = parseIntent(userMsg)
    if (!intent) {
      setMessages((p) => [...p, {
        id: `${msgId}-ai`, role: 'assistant',
        content: '我不太理解。支持：列出表、查询数据、统计信息。\n\n💡 提示：去「连接设置」页配置 LLM 模型，就能获得 AI 原生智能对话。',
      }])
      return
    }

    try {
      // 先显示"正在执行"
      setMessages((p) => [...p, {
        id: `${msgId}-ai`, role: 'assistant',
        content: `正在执行 ${intent.name}...`,
        events: [{ type: 'tool_call', content: `执行 ${intent.name}`, toolName: intent.name, toolArgs: intent.args }],
      }])

      const result = await executeTool(intent.name, intent.args)
      const summary = summarize(intent.name, result)

      setMessages((p) => p.map((m) =>
        m.id === `${msgId}-ai`
          ? { ...m, content: summary, events: [{ type: 'tool_result', content: `${intent.name} 完成`, toolName: intent.name, toolResult: result }] }
          : m,
      ))
    } catch (e: any) {
      setMessages((p) => p.map((m) =>
        m.id === `${msgId}-ai`
          ? { ...m, content: `执行失败：${e.message}` }
          : m,
      ))
    }
  }

  return (
    <div className="flex h-full flex-col">
      {/* 头部 */}
      <div className="flex items-center justify-between border-b border-border px-6 py-3">
        <div className="flex items-center gap-2">
          <Bot className="h-4 w-4 text-accent" />
          <span className="text-sm font-medium text-text-primary">Copilot</span>
          <span className={`rounded px-1.5 py-0.5 text-[10px] ${llmEnabled ? 'bg-success/20 text-success' : 'bg-bg-hover text-text-muted'}`}>
            {llmEnabled ? 'AI 原生' : '规则模式'}
          </span>
          {toolsCount > 0 && <span className="text-[11px] text-text-muted">{toolsCount} 个工具</span>}
        </div>
        <div className="flex items-center gap-2">
          {llmEnabled && (
            <button onClick={() => setMode(effectiveMode === 'llm' ? 'rule' : 'llm')}
              className="flex items-center gap-1 rounded-lg border border-border bg-bg-card px-2 py-1 text-[11px] text-text-secondary hover:bg-bg-hover"
              title={effectiveMode === 'llm' ? '切换到规则模式' : '切换到 AI 模式'}>
              <ArrowLeftRight className="h-3 w-3" />
              {effectiveMode === 'llm' ? 'AI 模式' : '规则模式'}
            </button>
          )}
          <button onClick={clear} className="rounded-lg p-1.5 text-text-muted hover:bg-bg-hover hover:text-text-secondary">
            <Trash2 className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* 消息列表 */}
      <div ref={scrollRef} className="flex-1 space-y-4 overflow-y-auto p-6">
        {messages.length === 0 && (
          <div className="flex flex-col items-center justify-center pt-20 text-center">
            <Bot className="mb-3 h-10 w-10 text-text-muted" />
            <p className="text-sm text-text-primary">PKS-DB Copilot</p>
            <p className="mt-1 text-xs text-text-muted">
              {llmEnabled
                ? `已发现 ${toolsCount} 个 MCP 工具，AI 可以自主操作数据库`
                : '配置 LLM 模型后，可使用 AI 原生智能对话'}
            </p>
            <div className="mt-4 flex flex-wrap justify-center gap-2">
              {['列出所有表', '统计信息', '查询 test_dash 前 10 条'].map((s) => (
                <button key={s} onClick={() => { setInput(s); inputRef.current?.focus() }}
                  className="rounded-lg border border-border bg-bg-card px-3 py-1.5 text-xs text-text-secondary hover:border-accent hover:text-accent transition-colors">
                  {s}
                </button>
              ))}
            </div>
          </div>
        )}

        {messages.map((msg) => (
          <div key={msg.id} className={cn('flex gap-3', msg.role === 'user' && 'flex-row-reverse')}>
            {/* 头像 */}
            <div className={cn('flex h-8 w-8 shrink-0 items-center justify-center rounded-full',
              msg.role === 'assistant' ? 'bg-accent-dim text-accent'
                : msg.role === 'system' ? 'bg-danger-dim text-danger'
                  : 'bg-bg-hover text-text-secondary')}>
              {msg.role === 'assistant' ? <Bot className="h-4 w-4" />
                : msg.role === 'system' ? <Zap className="h-4 w-4" />
                  : <User className="h-4 w-4" />}
            </div>

            <div className={cn('max-w-[75%] space-y-2', msg.role === 'user' && 'items-end')}>
              {/* 正文 */}
              <div className={cn('rounded-xl px-4 py-3 text-sm',
                msg.role === 'assistant' ? 'bg-bg-card text-text-primary'
                  : msg.role === 'system' ? 'bg-danger/10 text-danger'
                    : 'bg-accent text-white')}>
                <pre className="whitespace-pre-wrap break-words font-sans">{msg.content}</pre>
              </div>

              {/* 中间步骤（工具调用 / 结果） */}
              {msg.events && msg.events.length > 0 && msg.events.some(e => e.type !== 'answer') && (
                <div className="space-y-1.5">
                  {msg.events.filter((e) => e.type !== 'answer').map((e, i) => (
                    <div key={i} className={cn(
                      'flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs',
                      e.type === 'tool_call' ? 'bg-bg-panel text-text-secondary'
                        : e.type === 'error' ? 'bg-danger/10 text-danger'
                          : 'bg-success/10 text-success',
                    )}>
                      {e.type === 'tool_call' ? <Wrench className="h-3 w-3" />
                        : e.type === 'tool_result' ? <CheckIcon className="h-3 w-3" />
                          : <Zap className="h-3 w-3" />}
                      <span className="flex-1">{e.content}</span>
                      {e.toolName && (
                        <code className="text-[10px] opacity-60">{e.toolName}</code>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        ))}

        {/* 加载中 */}
        {loading && messages[messages.length - 1]?.role === 'user' && (
          <div className="flex gap-3">
            <div className="flex h-8 w-8 items-center justify-center rounded-full bg-accent-dim text-accent"><Bot className="h-4 w-4" /></div>
            <div className="flex items-center gap-2 rounded-xl bg-bg-card px-4 py-3 text-sm text-text-secondary">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              {effectiveMode === 'llm' ? 'AI 正在思考...' : '执行中...'}
            </div>
          </div>
        )}
      </div>

      {/* 输入栏 */}
      <div className="border-t border-border p-4">
        <div className="flex gap-2">
          <input ref={inputRef} value={input} onChange={(e) => setInput(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && !e.shiftKey && send()}
            placeholder={effectiveMode === 'llm' ? 'AI 原生对话：可以查数据、建表、搜索...' : '输入消息...'}
            className="flex-1 rounded-lg border border-border bg-bg-card px-4 py-2.5 text-sm text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none" />
          <button onClick={send} disabled={loading || !input.trim()}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2.5 text-sm text-white transition-colors hover:bg-accent-hover disabled:opacity-40">
            <Send className="h-3.5 w-3.5" /> 发送
          </button>
        </div>
      </div>
    </div>
  )
}

function CheckIcon({ className }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round">
      <polyline points="20 6 9 17 4 12" />
    </svg>
  )
}