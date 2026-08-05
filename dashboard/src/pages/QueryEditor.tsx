import { useState } from 'react'
import { Play, Loader2 } from 'lucide-react'
import { db, executeSql } from '../lib/api'
import Editor from '@monaco-editor/react'

const TOOLS = [
  { name: 'list_tables', args: '{}', label: '列出表' },
  { name: 'create_table', args: '{"table_name":"demo","fields":[{"name":"id","field_type":"i64"},{"name":"name","field_type":"string"}]}', label: '建表' },
  { name: 'dsqp_execute', args: '{"operation":"query","table":"demo","limit":10}', label: '查询' },
  { name: 'dsqp_execute', args: '{"operation":"insert","table":"demo","data":{"id":1,"name":"test"}}', label: '插入' },
  { name: 'search_similar', args: '{"table":"items","query":[0.1,0.2,0.3],"top_k":5}', label: '向量搜索' },
  { name: 'get_stats', args: '{}', label: '统计' },
]

const SQL_EXAMPLE = 'SELECT * FROM demo LIMIT 10;'

export default function QueryEditor() {
  const [mode, setMode] = useState<'rpc' | 'sql'>('rpc')
  const [toolName, setToolName] = useState('list_tables')
  const [argsStr, setArgsStr] = useState('{}')
  const [sql, setSql] = useState(SQL_EXAMPLE)
  const [result, setResult] = useState<any>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const [elapsed, setElapsed] = useState(0)

  async function execute() {
    setLoading(true)
    setError('')
    setResult(null)
    const start = performance.now()
    try {
      if (mode === 'rpc') {
        const args = JSON.parse(argsStr)
        const r = await db.rawCall(toolName, args)
        setResult(r)
      } else {
        const r = await executeSql(sql)
        setResult(r)
      }
    } catch (e: any) {
      setError(e.message)
    } finally {
      setElapsed(performance.now() - start)
      setLoading(false)
    }
  }

  return (
    <div className="animate-fade-in flex h-full flex-col gap-4">
      <div className="flex items-center justify-between">
        <h1 className="text-xl font-semibold text-text-primary">查询编辑器</h1>
        <div className="flex items-center gap-3">
          <div className="flex rounded-lg border border-border bg-bg-card p-0.5">
            {(['rpc', 'sql'] as const).map((m) => (
              <button key={m} onClick={() => setMode(m)}
                className={`rounded px-3 py-1 text-xs uppercase transition-colors ${mode === m ? 'bg-accent text-white' : 'text-text-secondary hover:text-text-primary'}`}>
                {m === 'rpc' ? 'DSQP' : 'SQL'}
              </button>
            ))}
          </div>
          <button onClick={execute} disabled={loading}
            className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-1.5 text-xs text-white transition-colors hover:bg-accent-hover disabled:opacity-40">
            {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />} 执行
          </button>
        </div>
      </div>

      {mode === 'rpc' && (
        <div className="flex flex-wrap gap-2">
          {TOOLS.map((t) => (
            <button key={t.label} onClick={() => { setToolName(t.name); setArgsStr(t.args); }}
              className="rounded-lg border border-border bg-bg-card px-2.5 py-1 text-xs text-text-secondary transition-colors hover:border-accent hover:text-accent">
              {t.label}
            </button>
          ))}
        </div>
      )}

      <div className="grid flex-1 grid-cols-2 gap-4 overflow-hidden">
        <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">
            {mode === 'rpc' ? `工具: ${toolName}` : 'SQL'}
          </div>
          <div className="flex flex-1 flex-col overflow-hidden">
            {mode === 'rpc' ? (
              <>
                <input value={toolName} onChange={(e) => setToolName(e.target.value)} placeholder="工具名"
                  className="border-b border-border bg-transparent px-4 py-2 text-sm font-mono text-text-primary focus:outline-none" />
                <div className="flex-1">
                  <Editor
                    height="100%"
                    defaultLanguage="json"
                    value={argsStr}
                    onChange={(val) => setArgsStr(val ?? '')}
                    options={{
                      minimap: { enabled: false },
                      fontSize: 13,
                      lineNumbers: 'on',
                      scrollBeyondLastLine: false,
                      wordWrap: 'on',
                      padding: { top: 8, bottom: 8 },
                    }}
                  />
                </div>
              </>
            ) : (
              <Editor
                height="100%"
                defaultLanguage="sql"
                value={sql}
                onChange={(val) => setSql(val ?? '')}
                options={{
                  minimap: { enabled: false },
                  fontSize: 13,
                  lineNumbers: 'on',
                  scrollBeyondLastLine: false,
                  wordWrap: 'on',
                  padding: { top: 8, bottom: 8 },
                }}
              />
            )}
          </div>
        </div>

        <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-bg-card">
          <div className="flex items-center justify-between border-b border-border px-4 py-2">
            <span className="text-xs text-text-muted">结果</span>
            {elapsed > 0 && <span className="text-xs text-text-muted">{elapsed.toFixed(0)}ms</span>}
          </div>
          <div className="flex-1 overflow-auto p-4">
            {error ? (
              <pre className="whitespace-pre-wrap font-mono text-sm text-danger">{error}</pre>
            ) : result != null ? (
              <pre className="whitespace-pre-wrap font-mono text-sm text-text-secondary">{JSON.stringify(result, null, 2)}</pre>
            ) : (
              <p className="text-sm text-text-muted">点击"执行"运行查询</p>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
