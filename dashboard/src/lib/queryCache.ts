/**
 * react-query 持久化基建（plan31 3.3）
 *
 * 两层结构：
 * - 本模块导出 queryClient（全局单例）+ IndexedDB persister——任何页面用
 *   useQuery 拿到的服务端数据自动落 IndexedDB（localforage 实例，复用
 *   localdb.ts 的分库惯例），刷新/离线时先回放缓存再后台刷新。
 * - 逐条查询持久化（experimental_createQueryPersister）挂在
 *   defaultOptions.queries.persister：数据新鲜度由 maxAge + buster 控制，
 *   过期/版本不符自动清除不回放。
 *
 * 新鲜度纪律（与 localdb.ts schema 缓存同一契约）：
 * - refetchOnRestore 默认 true：回放缓存后立即后台刷新，缓存只用于
 *   "先展示"不用于"省请求"——管理台宁可多拉一次也不看过期数据。
 * - buster 绑定构建版本（import.meta.env 的 hash 由 vite 注入）：升级后
 *   旧缓存整体作废，防结构变更后的类型错位。
 *
 * 不持久化的查询：显式传 persister: false 覆盖（高频轮询/大结果集页面）。
 */
import localforage from 'localforage'
import { QueryClient } from '@tanstack/react-query'
import { experimental_createQueryPersister } from '@tanstack/query-persist-client-core'

/** 持久化存储实例（与 localdb.ts 同库不同 store，互不干扰） */
export const queryCacheStore = localforage.createInstance({
  name: 'pks-db',
  storeName: 'react_query_cache',
})

/** 缓存版本标签：结构变更时改这个字符串即可整体作废旧缓存 */
const CACHE_BUSTER = 'v1'

/**
 * 逐条查询 persister：挂在 queryClient defaultOptions 上对所有 useQuery 生效。
 * maxAge 24h（回放上限，不是数据保鲜——refetchOnRestore 保证刷新即拉新）。
 */
export const queryPersister = experimental_createQueryPersister({
  storage: queryCacheStore,
  buster: CACHE_BUSTER,
  maxAge: 1000 * 60 * 60 * 24,
  refetchOnRestore: true,
})

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      // 全局 persister：useQuery 默认自动持久化；个别查询传 persister: false 退出
      persister: queryPersister.persisterFn as any,
      staleTime: 30_000, // 30s 内切回页面不重拉（缓存去重的核心收益）
      gcTime: 10 * 60_000, // 10 分钟未活跃即回收（IndexedDB 里还有副本）
      retry: 1,
      refetchOnWindowFocus: false, // 管理台切窗口不刷屏
    },
  },
})

/** 手动失效辅助：DDL/配置变更后调用（页面内直接用 useQueryClient 更常见） */
export function invalidate(queries: string) {
  return queryClient.invalidateQueries({ queryKey: [queries] })
}
