import { useState, useEffect, useRef, useCallback } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Share2, RefreshCw, Loader2 } from 'lucide-react'
import { api } from '../lib/api'
import type { SchemaRelationsView, SchemaNode } from '../lib/api'
import ReactForceGraph2D from 'react-force-graph-2d'

/** ER 图页（plan31 2.3）：entity_graph + relation_graph 只读全图。
 *
 * 力导向布局（react-force-graph-2d）；节点画表名 + 字段数徽标，点击
 * 节点在侧栏展开字段清单；边带 source_key → target_key 标签。
 */
export default function EntityRelations() {
  // 服务端状态走 useQuery（plan31 3.3）：schema 全图持久化回放（离线兜底），
  // DDL 后由页面 invalidate（建/删表处已有 invalidateSchemaCache 同类钩子）。
  const relQuery = useQuery({
    queryKey: ['schema-relations'],
    queryFn: () => api.getSchemaRelations().then((r) => (r.data || null) as SchemaRelationsView | null),
  })
  const view = relQuery.data ?? null
  const loading = relQuery.isFetching
  const error = relQuery.error?.message || ''
  const [selected, setSelected] = useState<SchemaNode | null>(null)
  const wrapRef = useRef<HTMLDivElement>(null)
  const [height, setHeight] = useState(520)

  function load() {
    relQuery.refetch()
  }

  useEffect(() => {
    function onResize() {
      if (wrapRef.current) setHeight(wrapRef.current.clientHeight - 36)
    }
    onResize()
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  const nodeMap = new Map<string, SchemaNode>()
  ;(view?.nodes || []).forEach((n) => nodeMap.set(n.table, n))

  const graphData = view
    ? {
        nodes: view.nodes.map((n) => ({
          id: n.table,
          name: n.table,
          fieldCount: n.fields.length,
        })),
        links: view.edges.map((e) => ({
          source: e.source,
          target: e.target,
          label: `${e.source_key} → ${e.target_key}`,
        })),
      }
    : { nodes: [], links: [] }

  // 节点绘制：圆角矩形 + 表名 + 字段数（canvas 直绘，力导向库的 nodeCanvasObject）
  const drawNode = useCallback((node: any, ctx: any, globalScale: any) => {
    const label = String(node.name || node.id || '')
    const fontSize = Math.max(11 / globalScale, 3)
    ctx.font = `${fontSize}px sans-serif`
    const textW = ctx.measureText(label).width
    const pad = fontSize * 0.6
    const w = textW + pad * 2
    const h = fontSize * 2.2
    const x = node.x - w / 2
    const y = node.y - h / 2
    ctx.fillStyle = 'rgba(59, 130, 246, 0.18)'
    ctx.strokeStyle = 'rgba(59, 130, 246, 0.9)'
    ctx.lineWidth = 1 / globalScale
    ctx.beginPath()
    ctx.roundRect(x, y, w, h, 4 / globalScale)
    ctx.fill()
    ctx.stroke()
    ctx.fillStyle = '#e2e8f0'
    ctx.textAlign = 'center'
    ctx.textBaseline = 'middle'
    ctx.fillText(label, node.x, node.y - fontSize * 0.25)
    ctx.fillStyle = 'rgba(148, 163, 184, 0.9)'
    ctx.font = `${fontSize * 0.75}px sans-serif`
    ctx.fillText(`${node.fieldCount} 字段`, node.x, node.y + fontSize * 0.65)
  }, [])

  const drawLinkLabel = useCallback((link: any, ctx: any, globalScale: any) => {
    const fontSize = Math.max(9 / globalScale, 2.5)
    ctx.font = `${fontSize}px sans-serif`
    ctx.fillStyle = 'rgba(148, 163, 184, 0.85)'
    ctx.textAlign = 'center'
    ctx.textBaseline = 'middle'
    const sx = (link.source.x + link.target.x) / 2
    const sy = (link.source.y + link.target.y) / 2
    ctx.fillText(String(link.label || ''), sx, sy)
  }, [])

  return (
    <div className="animate-fade-in space-y-4">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Share2 className="h-5 w-5 text-accent" />
          <h1 className="text-lg font-semibold text-text-primary">ER 图</h1>
          {view && (
            <span className="text-xs text-text-muted">
              {view.nodes.length} 张表 / {view.edges.length} 条关联
            </span>
          )}
        </div>
        <button
          onClick={load}
          className="flex items-center gap-1.5 rounded-lg border border-border bg-bg-panel px-3 py-1.5 text-xs text-text-secondary hover:bg-bg-hover"
        >
          {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />} 刷新
        </button>
      </div>

      {error && <p className="text-xs text-danger">{error}</p>}

      <div className="flex gap-4">
        <div ref={wrapRef} className="h-[520px] flex-1 overflow-hidden rounded-lg border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">
            实体关系力导向图（拖拽排布；点击表节点查看字段）
          </div>
          {graphData.nodes.length > 0 ? (
            <ReactForceGraph2D
              graphData={graphData}
              height={height}
              nodeCanvasObject={drawNode}
              linkCanvasObject={drawLinkLabel as any}
              linkDirectionalArrowLength={3.5}
              linkDirectionalArrowRelPos={1}
              onNodeClick={(node: any) => setSelected(nodeMap.get(node.id) || null)}
            />
          ) : (
            <div className="flex h-[480px] items-center justify-center text-sm text-text-muted">
              {loading ? '加载中…' : '暂无已注册实体——先在表管理页建表并定义关联'}
            </div>
          )}
        </div>

        {/* 选中节点的字段清单 */}
        <div className="w-72 shrink-0 rounded-lg border border-border bg-bg-card">
          <div className="border-b border-border px-4 py-2 text-xs text-text-muted">
            {selected ? `表 ${selected.table}` : '字段清单（点击左侧节点）'}
          </div>
          <div className="max-h-[480px] overflow-y-auto p-2">
            {selected ? (
              selected.fields.length === 0 ? (
                <p className="p-2 text-xs text-text-muted">该表无字段定义</p>
              ) : (
                selected.fields.map((f) => (
                  <div key={f.name} className="flex items-center justify-between rounded px-2 py-1.5 text-xs hover:bg-bg-hover">
                    <span className="flex items-center gap-1.5">
                      {f.primary_key && <span className="rounded bg-warning/20 px-1 text-[10px] text-warning">PK</span>}
                      {f.indexed && !f.primary_key && <span className="rounded bg-accent-dim px-1 text-[10px] text-accent">IX</span>}
                      <span className="text-text-primary">{f.name}</span>
                    </span>
                    <span className="font-mono text-text-muted">{f.type}</span>
                  </div>
                ))
              )
            ) : (
              <p className="p-2 text-xs text-text-muted">点击图中的表节点展开字段</p>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
