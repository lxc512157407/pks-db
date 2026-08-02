import { useState, useRef, useCallback } from 'react'
import { Eye, Play, Square, Loader2, Radio, CheckCircle } from 'lucide-react'
import { db } from '../lib/api'

interface WatchEvent {
  timestamp: string
  table?: string
  operation?: string
  data?: any
}

export default function Watch() {
  const [table, setTable] = useState('')
  const [watching, setWatching] = useState(false)
  const [events, setEvents] = useState<WatchEvent[]>([])
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const [sseSource, setSseSource] = useState<EventSource | null>(null)
  const eventLogRef = useRef<HTMLDivElement>(null)

  const startWatch = useCallback(async () => {
    if (!table.trim()) return
    setBusy(true)
    setError('')
    setEvents([])

    try {
      // 1. 通过 DSQP 发起 watch start
      const resp = await db.dsqp('watch', { action: 'start', table: table.trim() })
      const watchId = resp?.watch_id || resp?.id || Date.now().toString()

      // 2. 通过 SSE 订阅事件流
      const key = localStorage.getItem('pks_api_key') || ''
      const sseUrl = `/dsqp/events/${watchId}${key ? `?token=${key}` : ''}`
      const source = new EventSource(sseUrl)

      source.onmessage = (e) => {
        try {
          const data = JSON.parse(e.data)
          setEvents((prev) => [...prev, { timestamp: new Date().toISOString(), ...data }])
        } catch {
          setEvents((prev) => [...prev, { timestamp: new Date().toISOString(), data: e.data }])
        }
      }

      source.onerror = () => {
        source.close()
        setWatching(false)
        setSseSource(null)
      }

      setSseSource(source)
      setWatching(true)
    } catch (e: any) {
      setError(e.message)
    } finally {
      setBusy(false)
    }
  }, [table])

  function stopWatch() {
    sseSource?.close()
    setSseSource(null)
    setWatching(false)
    // 尝试通过 DSQP 停止（即使失败也无所谓）
    if (table.trim()) {
      db.dsqp('watch', { action: 'stop', table: table.trim() }).catch(() => {})
    }
  }

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <h1 className="flex items-center gap-2 text-xl font-semibold text-text-primary">
          <Eye className="h-5 w-5 text-accent" /> 实时订阅
        </h1>
        {watching && (
          <span className="flex items-center gap-1.5 rounded-lg bg-success/10 px-3 py-1 text-xs text-success">
            <Radio className="h-3 w-3 animate-pulse" /> 监听中
          </span>
        )}
      </div>

      {/* 订阅控制 */}
      <div className="rounded-xl border border-border bg-bg-card p-4">
        <div className="flex items-center gap-2">
          <input value={table} onChange={(e) => setTable(e.target.value)} disabled={watching}
            placeholder="监听的表名..."
            className="flex-1 rounded-lg border border-border bg-bg-panel px-3 py-2 text-sm focus:border-accent focus:outline-none disabled:opacity-50" />
          {!watching ? (
            <button onClick={startWatch} disabled={busy || !table.trim()}
              className="flex items-center gap-1.5 rounded-lg bg-accent px-4 py-2 text-xs text-white hover:bg-accent-hover disabled:opacity-40">
              {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
              开始监听
            </button>
          ) : (
            <button onClick={stopWatch}
              className="flex items-center gap-1.5 rounded-lg bg-danger px-4 py-2 text-xs text-white hover:bg-danger/80">
              <Square className="h-3.5 w-3.5" /> 停止
            </button>
          )}
        </div>
        <p className="mt-2 text-xs text-text-muted">
          监听指定表的数据变更（insert/update/delete），通过 SSE 实时推送。
        </p>
      </div>

      {error && <p className="text-sm text-danger">{error}</p>}

      {/* 事件流 */}
      <div className="rounded-xl border border-border bg-bg-card">
        <div className="flex items-center justify-between border-b border-border px-4 py-2">
          <span className="text-xs font-medium text-text-primary">事件流</span>
          <span className="text-xs text-text-muted">{events.length} 条</span>
        </div>
        <div ref={eventLogRef} className="max-h-96 overflow-y-auto p-3 space-y-2">
          {events.length === 0 ? (
            <div className="py-12 text-center text-sm text-text-muted">
              {watching ? '等待事件...' : '开始监听后，数据变更将实时显示在这里'}
            </div>
          ) : (
            events.map((e, i) => (
              <div key={i} className="flex items-start gap-2 rounded-lg bg-bg-panel p-2 text-xs">
                <CheckCircle className="mt-0.5 h-3 w-3 shrink-0 text-success" />
                <div className="flex-1">
                  <span className="text-text-muted">{e.timestamp}</span>
                  {e.table && <span className="ml-2 rounded bg-bg-hover px-1 text-text-secondary">{e.table}</span>}
                  {e.operation && <span className="ml-1 rounded bg-accent-dim px-1 text-accent">{e.operation}</span>}
                  {e.data && (
                    <pre className="mt-1 overflow-auto rounded bg-bg-base p-1.5 font-mono text-[10px] text-text-secondary">
                      {typeof e.data === 'string' ? e.data : JSON.stringify(e.data, null, 2)}
                    </pre>
                  )}
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  )
}