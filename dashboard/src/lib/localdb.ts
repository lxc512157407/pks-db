/**
 * 本地存储层 — localforage（IndexedDB）驱动
 *
 * 分层原则（plan31 §2）：
 * - localStorage：小配置键值（api key / perf / LLM 配置），同步读，保持不动
 * - 本模块：MB 级本地数据，异步——查询历史 / 结果集快照 / schema 缓存
 * - 服务端状态缓存：@tanstack/react-query persister（后续接入时复用本模块）
 *
 * 新鲜度纪律（缓存不得延迟太久）：查询历史/快照是 append-only 本地事实，无一致性问题；
 * schema 缓存是服务端数据的副本——正常路径总是先请求服务端并写穿透，缓存仅在
 * 请求失败时离线兜底（带 TTL + 主动失效，见 getSchemaCacheStale 注释）。
 *
 * localforage 默认 IndexedDB、自动降级 localStorage（老浏览器兜底），
 * 每个 store 独立实例（分库）避免键冲突。
 */
import localforage from 'localforage'

/** ID 生成：crypto.randomUUID 仅在安全上下文（https/localhost）可用；
 *  非 localhost 的 http 部署（如局域网 IP 访问 dashboard）没有该 API——
 *  兜底走 getRandomValues 手拼 v4。 */
function genId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID()
  }
  const b = new Uint8Array(16)
  crypto.getRandomValues(b)
  b[6] = (b[6] & 0x0f) | 0x40
  b[8] = (b[8] & 0x3f) | 0x80
  const hex = Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('')
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`
}

/** 查询历史条目（QueryEditor 写入） */
export interface QueryHistoryEntry {
  id: string
  sql: string
  /** 结果摘要：行数 + 首行截断，不存全量结果 */
  rows?: number
  preview?: string
  durationMs?: number
  success: boolean
  createdAt: number
}

/** 结果集快照（导出 CSV 的本地源，不重新查询） */
export interface ResultSnapshot {
  id: string
  sql: string
  columns: string[]
  rows: any[][]
  createdAt: number
}

const historyStore = localforage.createInstance({
  name: 'pks-db',
  storeName: 'query_history',
})

const snapshotStore = localforage.createInstance({
  name: 'pks-db',
  storeName: 'result_snapshots',
})

const schemaStore = localforage.createInstance({
  name: 'pks-db',
  storeName: 'schema_cache',
})

const HISTORY_KEY = 'entries'
const HISTORY_MAX = 1000
const SNAPSHOT_MAX = 20

// ── 查询历史 ────────────────────────────────────────────────

export async function getHistory(): Promise<QueryHistoryEntry[]> {
  return (await historyStore.getItem<QueryHistoryEntry[]>(HISTORY_KEY)) ?? []
}

export async function addHistory(entry: Omit<QueryHistoryEntry, 'id' | 'createdAt'>): Promise<void> {
  const list = await getHistory()
  // 相邻去重：同 SQL 连续执行只刷新时间戳（历史记录按查询语句聚合）
  const last = list[0]
  if (last && last.sql === entry.sql) {
    last.createdAt = Date.now()
    last.rows = entry.rows
    last.durationMs = entry.durationMs
    last.success = entry.success
    await historyStore.setItem(HISTORY_KEY, list)
    return
  }
  list.unshift({ ...entry, id: genId(), createdAt: Date.now() })
  await historyStore.setItem(HISTORY_KEY, list.slice(0, HISTORY_MAX))
}

export async function clearHistory(): Promise<void> {
  await historyStore.removeItem(HISTORY_KEY)
}

// ── 收藏（独立键，不受 clearHistory 影响） ────────────────────

const FAVORITES_KEY = 'favorites'

export async function getFavorites(): Promise<QueryHistoryEntry[]> {
  return (await historyStore.getItem<QueryHistoryEntry[]>(FAVORITES_KEY)) ?? []
}

export async function addFavorite(entry: { sql: string }): Promise<QueryHistoryEntry> {
  const list = await getFavorites()
  if (list.some((f) => f.sql === entry.sql)) return list.find((f) => f.sql === entry.sql)!
  const fav: QueryHistoryEntry = {
    ...entry,
    id: genId(),
    success: true,
    createdAt: Date.now(),
  }
  list.unshift(fav)
  await historyStore.setItem(FAVORITES_KEY, list)
  return fav
}

export async function removeFavorite(id: string): Promise<void> {
  const list = await getFavorites()
  await historyStore.setItem(
    FAVORITES_KEY,
    list.filter((f) => f.id !== id),
  )
}

// ── 结果集快照 ──────────────────────────────────────────────

export async function saveSnapshot(snap: Omit<ResultSnapshot, 'id' | 'createdAt'>): Promise<ResultSnapshot> {
  const full: ResultSnapshot = { ...snap, id: genId(), createdAt: Date.now() }
  await snapshotStore.setItem(full.id, full)
  // 环形淘汰：只留最近 SNAPSHOT_MAX 份（localforage keys() 保序不够可靠，按 createdAt 排序）
  const all = await listSnapshots()
  const evict = all.slice(SNAPSHOT_MAX)
  for (const e of evict) await snapshotStore.removeItem(e.id)
  return full
}

export async function listSnapshots(): Promise<ResultSnapshot[]> {
  const keys = await snapshotStore.keys()
  const items = await Promise.all(
    keys.map((k) => snapshotStore.getItem<ResultSnapshot>(k)),
  )
  return items
    .filter((x): x is ResultSnapshot => !!x)
    .sort((a, b) => b.createdAt - a.createdAt)
}

export async function getSnapshot(id: string): Promise<ResultSnapshot | null> {
  return await snapshotStore.getItem<ResultSnapshot>(id)
}

// ── schema 缓存（新鲜度契约：stale 只做离线兜底，不做先展示） ──
//
// 延迟约束（plan31）：缓存不得让用户看到过期结构——
// 1. 正常路径：页面加载总是先请求服务端，成功后**写穿透**刷新缓存
// 2. 离线路径：仅当服务端请求失败（网络/服务不可达）才回退缓存，且 UI 标注“离线缓存（时间戳）”
// 3. 主动失效：建表/删表成功后调用 invalidateSchemaCache()，下次加载必走服务端
// 4. TTL 兜底：超过 SCHEMA_TTL_MS 的缓存连离线兜底资格都没有（直接当不存在）
const SCHEMA_KEY = 'tables'
const SCHEMA_TTL_MS = 10 * 60 * 1000

export async function saveSchemaCache(tables: unknown): Promise<void> {
  await schemaStore.setItem(SCHEMA_KEY, { tables, cachedAt: Date.now() })
}

/** 离线兜底读：仅在调用方请求服务端失败后调用；过期（>TTL）返回 null 视同无缓存。 */
export async function getSchemaCacheStale(): Promise<{ tables: unknown; cachedAt: number } | null> {
  const cached = await schemaStore.getItem<{ tables: unknown; cachedAt: number }>(SCHEMA_KEY)
  if (!cached) return null
  if (Date.now() - cached.cachedAt > SCHEMA_TTL_MS) return null
  return cached
}

/** 主动失效：DDL（建表/删表）成功后调用，确保下次加载走服务端。 */
export async function invalidateSchemaCache(): Promise<void> {
  await schemaStore.removeItem(SCHEMA_KEY)
}

// ── CSV 导出（本地快照源，不重新查询） ────────────────────────

export function snapshotToCsv(snap: ResultSnapshot): string {
  const esc = (v: any): string => {
    if (v == null) return ''
    const s = typeof v === 'object' ? JSON.stringify(v) : String(v)
    return /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s
  }
  const lines = [snap.columns.map(esc).join(',')]
  for (const row of snap.rows) lines.push(row.map(esc).join(','))
  return lines.join('\n')
}

export function downloadCsv(filename: string, csv: string): void {
  const blob = new Blob(['\ufeff' + csv], { type: 'text/csv;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.click()
  URL.revokeObjectURL(url)
}
