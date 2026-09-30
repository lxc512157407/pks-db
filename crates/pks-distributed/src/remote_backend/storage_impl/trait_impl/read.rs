//! read 域方法体（自 trait_impl.rs 抽壳下沉，方法体 1:1）。

use super::*;

impl RemoteShardBackend {

    pub(crate) fn get_raw__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        // Phase 1 不分片：所有节点有完整数据副本，get_raw 始终本地读。
        // Lease 过期时本地读可能读到过期数据，但 get_raw 用于原始二进制访问，
        // 不值得为此引入 remote_get_raw 接口。Phase 2 分片后改为分片感知路由。
        if !self.should_read_locally() {
            tracing::debug!("follower get_raw ran during lease expiry; may read stale data");
        }
        self.local.get_raw(table, key)
    }

    pub(crate) fn get__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // Phase 1b: 计算节点热行缓存（stateless_mode 下读穿透）
        if self.stateless_mode {
            if let Some(ref cache) = self.compute_cache
                && let Some(row) = cache.get(table, key)
            {
                return Ok(Some(row));
            }
            // Phase 1b: 本地缓存回退（miss 热行缓存后查本地 PaxBackend 缓存）
            if let Ok(Some(row)) = self.local.get(table, key) {
                // 回填热行缓存，后续请求直接命中
                if let Some(cache) = &self.compute_cache {
                    cache.insert(table, key, Arc::clone(&row));
                }
                return Ok(Some(row));
            }
        }
        // Phase 2 分片模式：先检查本节点是否持有目标 shard 数据。
        // CR-2026-09-08-P13b：内部表（`__` 前缀）是每节点本地表，不参与分片
        // 转发（与 scan 侧 P13 同语义；serve_http 的迁移调度器周期查
        // __migration_tasks，不豁免会形成跨节点转发风暴，挤爆限流）。
        // CR-2026-09-08-P20a：单次 resolve + 行动重验（同 insert_binary）——
        // 原判定与转发各 resolve 一次，两次之间认知更新会使转发目标漂移。
        if self.shard_router.is_some() && !crate::auth::is_internal_table(table) {
            let target = self.resolve_target_node(table, key);
            if target != self.config.local_id && !self.is_target_leader(table, key) {
                // 数据不在本节点：转发到目标 shard Leader
                let row = self.rpc.remote_get(target, table, key)?;
                // Phase 1b: RPC miss 后写缓存
                if self.stateless_mode
                    && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
                {
                    cache.insert(table, key, Arc::clone(row));
                }
                return Ok(row);
            }
        }
        // 数据在本节点：Lease 读决策（P24：表级判定——本机是 shard leader /
        // 内部表 → 权威本地读；lease 过期的 follower 转发到该表 shard leader）
        if self.should_read_table_locally(table, key) {
            self.local.get(table, key)
        } else {
            // Follower + Lease 过期：转发到该表 shard Leader（P24：原 route_target
            // 是全局 leader，与表所在 shard 不一致时对端再 merge 转回 = 环）
            match self.read_redirect_target(table, key) {
                Some(target) => {
                    let row = self.rpc.remote_get(target, table, key)?;
                    // Phase 1b: RPC miss 后写缓存
                    if self.stateless_mode
                        && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
                    {
                        cache.insert(table, key, Arc::clone(row));
                    }
                    Ok(row)
                }
                None => self.local.get(table, key), // 解析回本机（竞态兜底）：本地读
            }
        }
    }

    pub(crate) fn scan_raw__shell(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.ensure_safe_read()?;
        self.local.scan_raw(table)
    }

    pub(crate) fn scan__shell(&self, table: &str) -> PksResult<Vec<Row>> {
        // P24：表级判定（本机 shard leader / 内部表 → 本地读 + 跨分片合并；
        // lease 过期 → 转发该表 shard leader，由 Leader 执行本地读 + 合并）
        if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地读 + 跨分片合并
            let local_rows = self.local.scan(table)?;
            self.merge_remote_scan(table, local_rows, &HashMap::new())
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期（ReadIndex/RedirectToLeader）→
            // 转发到该表 shard Leader（原 route_target 全局 leader 会与表 shard
            // 不一致，对端 merge 再转回 = ping-pong 环），由 Leader 执行本地读
            // + 跨分片合并，保证线性一致（不再静默返回过期数据）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, &HashMap::new()),
                None => {
                    let local_rows = self.local.scan(table)?;
                    self.merge_remote_scan(table, local_rows, &HashMap::new())
                } // 解析回本机（竞态兜底）
            }
        }
    }

    pub(crate) fn scan_projected__shell(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        // P24：表级判定（同 scan）
        let merged = if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地投影读 + 跨分片合并
            let local_rows = self.local.scan_projected(table, fields)?;
            // 投影已在本地执行，远程分片返回全量行后再投影
            self.merge_remote_scan(table, local_rows, &HashMap::new())?
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期 → 转发到该表 shard Leader
            // 取全量行，再本地投影（原 route_target 全局 leader 会形成环）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, &HashMap::new())?,
                None => {
                    let local_rows = self.local.scan_projected(table, fields)?;
                    self.merge_remote_scan(table, local_rows, &HashMap::new())?
                } // 解析回本机（竞态兜底）
            }
        };
        // 对远程行的投影（复用 StorageBackend trait 方法，但这里需要手动投影）
        if fields.is_empty() {
            return Ok(merged);
        }
        let projected: Vec<Row> = merged
            .into_iter()
            .map(|row| {
                let mut new_fields = Vec::new();
                let mut new_values = smallvec::smallvec![];
                for (i, fname) in row.field_names.iter().enumerate() {
                    if fields.contains(fname) {
                        new_fields.push(fname.clone());
                        if i < row.values.len() {
                            new_values.push(row.values[i].clone());
                        } else {
                            new_values.push(CompactValue::Null);
                        }
                    }
                }
                Row {
    system_values: std::collections::HashMap::new(),
                    key: row.key,
                    field_names: Arc::new(new_fields),
                    values: new_values,
                }
            })
            .collect();
        Ok(projected)
    }

    pub(crate) fn scan_filtered__shell(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        // P24：表级判定（同 scan）
        if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地过滤读 + 跨分片合并
            let local_rows = self.local.scan_filtered(table, filters)?;
            // 远程行已在远程节点执行过滤（GrpcNodeClient 转发带 filters 的 scan）
            // 本地行已过滤，合并结果无需再过滤
            self.merge_remote_scan(table, local_rows, filters)
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期 → 转发到该表 shard Leader
            // （带 filters 下推；原 route_target 全局 leader 会形成环）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, filters),
                None => {
                    let local_rows = self.local.scan_filtered(table, filters)?;
                    self.merge_remote_scan(table, local_rows, filters)
                } // 解析回本机（竞态兜底）
            }
        }
    }

    pub(crate) fn scan_range__shell(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.ensure_safe_read()?;
        let local_rows = self.local.scan_range(table, start, end)?;
        // 远程分片的范围扫描：scan_range 在各分片本地执行，合并结果
        // 注意：不同分片的数据范围不重叠（按 shard_key 哈希），所以合并是安全的
        self.merge_remote_scan(table, local_rows, &HashMap::new())
    }

    pub(crate) fn count__shell(&self, table: &str) -> PksResult<u64> {
        // Bug 1 加固 + P24：Follower Lease 过期 → 转发整个 count 到该表 shard
        // Leader（原 route_target 全局 leader 会形成环），由 Leader 完成本地
        // count + 跨分片求和，保证线性一致
        if !self.should_read_table_locally(table, 0) {
            if let Some(target) = self.read_redirect_target(table, 0) {
                let rows = self.rpc.remote_scan(target, table, &HashMap::new())?;
                return Ok(rows.len() as u64);
            }
            // 解析回本机（竞态兜底）：落到下方本地 count 路径
        }
        match &self.shard_router {
            None => self.local.count(table),
            Some(router) => {
                // 单节点模式：直接本地 count
                if self.config.replication.is_single_node() {
                    return self.local.count(table);
                }
                // 多分片：并行 count 各分片，求和
                let shards = router.shard_ids();
                let local_id = self.config.local_id;
                let rpc = Arc::clone(&self.rpc);

                let handles: Vec<_> = shards
                    .into_iter()
                    .filter_map(|shard| {
                        let leader = router.shard_leader(shard)?;
                        let table_s = table.to_string();
                        let rpc = Arc::clone(&rpc);
                        let local = Arc::clone(&self.local);
                        Some(std::thread::spawn(move || -> PksResult<u64> {
                            if leader == local_id {
                                local.count(&table_s)
                            } else {
                                // 远程 count：用 scan + len 近似（remote_count 方法未在 RPC trait 中定义）
                                let rows = rpc.remote_scan(leader, &table_s, &HashMap::new())?;
                                Ok(rows.len() as u64)
                            }
                        }))
                    })
                    .collect();

                let mut total: u64 = 0;
                for h in handles {
                    total += h.join().map_err(|_| {
                        PksError::Internal("cross-shard count thread panicked".into())
                    })??;
                }
                Ok(total)
            }
        }
    }

    pub(crate) fn list_tables__shell(&self) -> PksResult<Vec<String>> {
        self.local.list_tables()
    }
}
