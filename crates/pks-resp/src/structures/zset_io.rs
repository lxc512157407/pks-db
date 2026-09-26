use super::*;
impl<'a> StructureIo<'a> {
    /// ZSCORE O(1)：member key 存 8 字节 f64 bits（BE）。
    pub fn zscore_mixed(&self, key: &[u8], member: &[u8]) -> Option<f64> {
        let mk = member_key(TAG_ZSET, key, b'm', member);
        let raw = self.engine.get(self.ns, &mk).ok().flatten()?;
        if raw.len() != 8 {
            return None;
        }
        Some(f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap())))
    }

    /// ZINCRBY（混合路径）O(1)：member key 读改写；member key miss 时
    /// fallback = zset_load（合并读）取当前值 → zadd_mixed 落 member key。
    /// 注册表 score 不即时同步（同 hset_flat 注释：同步 = 每 op 全扫
    /// chunk 的线性税；一致性靠 zset_load 合并读 + 整写全量重写）。
    /// 同键分片锁（29-🟠-11 并发丢写修复）。
    /// 返回 Some(Ok(new_score)) / Some(Err(原因)) / None=内部错误。
    pub fn zincrby_mixed(&self, key: &[u8], incr: f64, member: &[u8]) -> Option<Result<f64, String>> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let mk = member_key(TAG_ZSET, key, b'm', member);
        if let Some(raw) = self.engine.get(self.ns, &mk).ok().flatten() {
            if raw.len() == 8 {
                let cur = f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap()));
                let new = cur + incr;
                if new.is_nan() {
                    return Some(Err("increment would produce NaN".into()));
                }
                // 先置位后写（崩溃顺序契约①，同 hset_flat——29-🟠-10）
                self.counter_mark_dirty(TAG_ZSET, key).ok()?;
                self.engine
                    .insert(self.ns, &mk, &new.to_bits().to_be_bytes())
                    .ok()?;
                // plan56 P0：树增量维护（O(log N)，无树零动作）
                zset_tree_upsert(self.engine, self.ns, key, Some(cur), new, member);
                return Some(Ok(new));
            }
        }
        // member key miss：合并读（注册表 + member key 双源）取当前值
        let cur = self
            .zset_load(key)
            .into_iter()
            .find(|(_, m)| m == member)
            .map(|(s, _)| s);
        let new = match cur {
            Some(s) => s + incr,
            None => incr,
        };
        if new.is_nan() {
            return Some(Err("increment would produce NaN".into()));
        }
        self.zadd_flat_locked(key, new, member)?;
        Some(Ok(new))
    }

    /// ZADD 单 member（混合路径）O(1)。同键分片锁（29-🟠-11 并发丢写修复）。
    /// 返回 Some(added)。
    pub fn zadd_mixed(&self, key: &[u8], score: f64, member: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        self.zadd_flat_locked(key, score, member)
    }

    /// zadd_mixed 的无锁内芯（调用方已持同键分片锁；zincrby_mixed 复用）。
    pub(crate) fn zadd_flat_locked(&self, key: &[u8], score: f64, member: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_ZSET, key, b'm', member);
        // 一次读同时判定 existed 与取旧分（树增量维护需要 old score）
        let old_raw = self.engine.get(self.ns, &mk).ok().flatten();
        let old_score = old_raw
            .as_ref()
            .filter(|r| r.len() == 8)
            .map(|r| f64::from_bits(u64::from_be_bytes(r.as_slice().try_into().unwrap())));
        let existed = old_raw.is_some();
        if existed {
            // score 更新：先置位后写（崩溃顺序契约①，同 hset_flat）
            self.counter_mark_dirty(TAG_ZSET, key).ok()?;
            self.engine
                .insert(self.ns, &mk, &score.to_bits().to_be_bytes())
                .ok()?;
            // plan56 P0：树增量维护（O(log N)，无树零动作）
            zset_tree_upsert(self.engine, self.ns, key, old_score, score, member);
        } else {
            // 新 member：注册表先行（契约②，同 hset_flat）
            self.registry_append(TAG_ZSET, key, (score, member.to_vec()), zset_encode, zset_decode).ok()?;
            self.counter_adjust_keep_dirty(TAG_ZSET, key, 1).ok()?;
            self.engine
                .insert(self.ns, &mk, &score.to_bits().to_be_bytes())
                .ok()?;
            zset_tree_upsert(self.engine, self.ns, key, None, score, member);
        }
        Some(if existed { 0 } else { 1 })
    }

    /// ZREM 单/多 member（混合路径）O(1)/项。同键分片锁（29-🟠-11）。
    /// 批删核心复用（plan56 树分派补齐）：K 个命中成员 = member key 批删 +
    /// 计数一次调 + 注册表单趟批删 + 树一次批量维护（原逐个循环 = K 次
    /// 注册表全扫 + K 次潜在整树深拷贝）。
    pub fn zrem_mixed(&self, key: &[u8], members: &[Vec<u8>]) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        // 收集命中受害集（member key 命中 = plan47 期数据；miss = 旧数据/
        // 不存在——既有行为：不计删除，保守跳过）。参数重复成员去重。
        let mut victims: Vec<(f64, Vec<u8>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for m in members {
            if !seen.insert(m.clone()) {
                continue;
            }
            let mk = member_key(TAG_ZSET, key, b'm', m);
            let old_score = self
                .engine
                .get(self.ns, &mk)
                .ok()
                .flatten()
                .filter(|r| r.len() == 8)
                .map(|r| f64::from_bits(u64::from_be_bytes(r[..8].try_into().unwrap())));
            if let Some(s) = old_score {
                victims.push((s, m.clone()));
            }
        }
        self.zrem_victims_locked(key, &victims)
    }

    /// 批量 member 删除核心（调用方已持同键分片锁；victims 全部确认存在
    /// ——member key 命中或树快照切片）。member key 逐删（个别缺失容忍：
    /// 纯旧数据无 member key，注册表批删仍覆盖）；计数一次调；注册表单趟
    /// 批删；树一次批量维护（慢路径深拷贝一次而非 K 次）。计数归零 →
    /// 键消失（同 zset_store 空写塌缩面：计数器/注册表/树/pax 全清）。
    /// 返回 Some(removed) / None=内部错误。
    pub(crate) fn zrem_victims_locked(&self, key: &[u8], victims: &[(f64, Vec<u8>)]) -> Option<i64> {
        if victims.is_empty() {
            return Some(0);
        }
        for (_, m) in victims {
            let mk = member_key(TAG_ZSET, key, b'm', m);
            let _ = self.engine.remove(self.ns, &mk);
        }
        self.counter_adjust_keep_dirty(TAG_ZSET, key, -(victims.len() as i64))
            .ok()?;
        let member_set: std::collections::HashSet<Vec<u8>> =
            victims.iter().map(|(_, m)| m.clone()).collect();
        self.registry_remove_batch(
            TAG_ZSET,
            key,
            &member_set,
            zset_decode,
            |(_, mem)| mem.as_slice(),
            zset_encode,
        )
        .ok()?;
        zset_tree_remove_batch(self.engine, self.ns, key, victims);
        // Redis 语义：最后一个 member 删掉后 zset 键消失。
        // 塌缩面 = zset_tree_invalidate（条目真删 + pax 清，对齐
        // delete_user_key 生命周期纪律；原 zrem_mixed 此处留空树占位条目
        // 且不 pax_drop——persist 模式 ZREM 删到空泄漏 pax 文件，一并修）
        let new_n = self.counter_get(TAG_ZSET, key) & !DIRTY_MARK;
        if new_n == 0 {
            self.clear_counter(TAG_ZSET, key);
            let _ = self.shard_remove(TAG_ZSET, key);
            zset_tree_invalidate(self.engine, self.ns, key);
        }
        Some(victims.len() as i64)
    }

    /// 树路径批量删除入口（ZREMRANGEBYRANK/BYSCORE/ZPOP* 命令层用）：
    /// 前置 = 计数器键存在且净计数 == expected_total（受害集来源树快照的
    /// total）。不满足（纯旧数据键无计数器/渐进迁移态计数漂移——树 total
    /// 含未被计数覆盖的旧成员，批删 -K 会误塌缩致注册表复活）→ None，
    /// 调用方走 W0 整写（zset_store 自愈：member key 对齐 + 计数收敛）。
    pub fn zrem_victims_tree(
        &self,
        key: &[u8],
        victims: &[(f64, Vec<u8>)],
        expected_total: usize,
    ) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let mut ck = internal_key(TAG_ZSET, key);
        ck.push(MEMBER_SEP);
        ck.push(COUNTER_SUFFIX);
        if self.engine.get(self.ns, &ck).ok().flatten().is_none() {
            return None; // 无计数器：纯旧数据键，W0 兜底
        }
        if (self.counter_get(TAG_ZSET, key) & !DIRTY_MARK) != expected_total as u64 {
            return None; // 计数漂移（迁移中间态）：W0 整写自愈
        }
        self.zrem_victims_locked(key, victims)
    }

    /// 树 peek 公开面（只查不建，读侧 clone Arc 后放锁）：树路径写分派
    /// （ZPOP*/ZREMRANGE* 圈受害集）用——与 zset_range_view 的三态纪律
    /// 一致：peek 无树不自动重建（写路径暖机交给整写收敛点），pax 兜底
    /// 不适用（rank 语义 pax 未覆盖），直接 W0。
    pub fn zset_tree_peek_view(&self, key: &[u8]) -> Option<std::sync::Arc<ZsetTree>> {
        zset_tree_peek(self.engine, self.ns, key)
    }

    /// ZCARD O(1)：计数器（掩新鲜度位，同 hlen_mixed）+ fallback 校准。
    pub fn zcard_mixed(&self, key: &[u8]) -> u64 {
        let mut k = internal_key(TAG_ZSET, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let has_counter = self
            .engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .is_some();
        if has_counter {
            return self.counter_get(TAG_ZSET, key) & !DIRTY_MARK;
        }
        let n = self.zset_load(key).len() as u64;
        if n > 0 {
            let _ = self.counter_set(TAG_ZSET, key, n);
        }
        n
    }

    /// ZSet 全量读（双源合并，plan47 W3）：member 清单来自注册表，score
    /// 优先取 member key（摊平 ZADD/ZINCRBY 的事实源）。否则 ZRANGE 会
    /// 显示摊平更新前的旧 score（正确性 bug，同 hash_load 注释）。
    /// 崩溃契约②：注册表重复 member 由去重收敛（末值胜 + 排序归一）。
    pub fn zset_load(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let raw = self.shard_load(TAG_ZSET, key, zset_decode).unwrap_or_default();
        let mut pos: std::collections::HashMap<Vec<u8>, usize> =
            std::collections::HashMap::with_capacity(raw.len());
        let mut items: Vec<(f64, Vec<u8>)> = Vec::with_capacity(raw.len());
        for (s_reg, m) in raw {
            let s = self
                .engine
                .get(self.ns, &member_key(TAG_ZSET, key, b'm', &m))
                .ok()
                .flatten()
                .filter(|raw| raw.len() == 8)
                .map(|raw| f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap())))
                .unwrap_or(s_reg);
            match pos.entry(m.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => items[*e.get()].0 = s,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(items.len());
                    items.push((s, m));
                }
            }
        }
        // 编码序不保序（更新 score 会重排）——读时统一排序。
        // plan56 P0：排序器与树统一为 total_cmp（IEEE-754 全序：-0.0 < +0.0
        // 确定序，无 NaN 抖动）——partial_cmp().unwrap_or(Equal) 在有符号零上
        // 序依赖初始输入序（edge 测试实锤：权威自身乱序），树内序契约
        // （zset_cmp=total_cmp）与其逐位对齐是树一致性的前提。
        items.sort_by(zset_cmp);
        items
    }

    /// ZSet 枚举视图（对拍回归 29-🟠-10）：注册表干净 → 直接解码 + 排序
    /// （零 member key 点查）；脏 → 合并读。纯读消费面（ZRANGE/
    /// ZRANGEBYSCORE/ZCOUNT/ZRANK/ZMSCORE/SCAN）用它；读改写整写
    /// （ZADD 多对/ZPOPMIN/ZREMRANGE*）继续用 zset_load。
    /// 去重两态都要（同 hash_load_view：崩溃残留可落"干净"态）。
    pub fn zset_load_view(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let counter = self.counter_get(TAG_ZSET, key);
        if counter & DIRTY_MARK != 0 {
            return self.zset_load(key);
        }
        let raw = self.shard_load(TAG_ZSET, key, zset_decode).unwrap_or_default();
        let mut items = if raw.len() as u64 == counter {
            raw
        } else {
            dedup_score_members_keep_last(raw)
        };
        // 同 zset_load：total_cmp 全序（plan56 P0 两序统一）
        items.sort_by(zset_cmp);
        items
    }

    /// plan56 P0：过门槛大 zset 的有序视图（树分派入口）。
    /// 有树/建树成功 → 树二分亚线性；未过门槛 → None（调用方走全量）。
    /// 一致性：全程持同键分片锁——树查询与树维护（写路径同锁）串行，
    /// Redis 单键串行同款语义；建树源 = zset_load（合并读权威）。
    pub fn zset_sorted_view(&self, key: &[u8]) -> Option<std::sync::Arc<ZsetTree>> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let idx = tree_shard_index(self.ns, key);
        let mut shard = TREE_SHARDS[idx].map.write();
        let ident = tree_ident(self.engine, self.ns, key);
        if let Some(tree) = shard.get(&ident) {
            return Some(std::sync::Arc::clone(tree));
        }
        let items = self.zset_load(key);
        if items.len() < ZSET_TREE_MIN {
            return None;
        }
        pax_zset_refresh(self.engine, self.ns, key, &items);
        let tree = std::sync::Arc::new(ZsetTree::from_sorted_flat(items));
        shard.insert(ident, std::sync::Arc::clone(&tree));
        Some(tree)
    }

    /// plan56 P0：分数区间查询（ZRANGEBYSCORE/ZCOUNT 树路径）。
    /// min/max = (值, 是否开区间)——与 commands_ext::score_in_range 语义
    /// 逐位对齐（闭 [a,b] / 开 (a,b) / inf 边界）。返回 Some(区间内切片)
    /// 当且仅当树可用；None 走全量路径。
    pub fn zset_range_view(
        &self,
        key: &[u8],
        min: (f64, bool),
        max: (f64, bool),
    ) -> Option<Vec<(f64, Vec<u8>)>> {
        // plan56 L2 三态分派（peek 不建树——get_or_build 的自动重建会吞掉
        // pax 兜底分支，bench 实锤 93ms 全量重建）：
        // ①树在 → 二分（热路径稳态）；②树失 pax 在 → 剪枝扫（冷路径，
        // 重启后/失效后免重建）；③双失 → 建树暖机（get_or_build，一次性）。
        let tree = match zset_tree_peek(self.engine, self.ns, key) {
            Some(t) => {
                // plan56 L2.5 读时懒落盘：树新鲜（写侧同步维护）但盘上文件
                // 过旧（点写后从未收敛整写）→ 顺带 flush 一次（读路径一次性
                // 代价，重启收益）。pax_lazy_flush 内部三重前置检查，未开
                // 落盘/文件已新 = 零成本 no-op。
                pax_lazy_flush(self.engine, self.ns, key, &t);
                t
            }
            None => {
                // 树缺失：pax 表在则剪枝扫兜底（LIMIT 语义与调用方同构——
                // 全量命中集上 skip/take，这里取 usize::MAX）
                if let Some(hit) = pax_zset_range(self.engine, self.ns, key, min, max, usize::MAX) {
                    return Some(hit);
                }
                // pax 也无（首次查询/invalidate 后）：建树暖机
                self.zset_sorted_view(key)?
            }
        };
        // 分块有序表区间收集：整块跳过（下界前）+ 块内二分 + 越上界提前
        // 终止——谓词与 score_in_range 逐字一致（min>max 时 in_lo 起点
        // 后置/上界即断，自然得空区间——Redis ZCOUNT z 10 5 = 0 语义）。
        Some(tree.collect_range(min, max))
    }

    pub fn zset_store(&self, key: &[u8], items: &[(f64, Vec<u8>)]) -> Result<(), String> {
        // plan56 P0：整写后同步树（有树替换/无树跳过）。同键分片锁覆盖
        // "引擎写 + 树替换"序列——锁内树与引擎一致；空写=键消失=清树。
        // （调用方均未持该锁——整写入口在命令层，锁序单一无死锁面。）
        let _g = registry_shard(TAG_ZSET, key).lock();
        // plan56 L2.5：版本先于数据推进（崩溃窗口 = 版本 > 数据/文件 →
        // 加载校验错配 → 弃文件重建，绝不读陈旧快照）
        pax_version_bump(self.engine, self.ns, key);
        let r = if items.is_empty() {
            // 同 hash_store：计数器一并清（残留计数 + dirty 位污染下一个新建）
            self.clear_counter(TAG_ZSET, key);
            let r = self.shard_remove(TAG_ZSET, key);
            zset_tree_replace(self.engine, self.ns, key, &[]);
            pax_zset_drop(self.engine, self.ns, key);
            r
        } else {
            // plan47 W3：整写路径同步 member key（score 存 f64 bits），
            // 与 hash_store 同理——防止摊平侧把既有 member 判成新增。
            // 缩容整写（ZPOPMIN/ZREMRANGE* W0 路径）经 diff 清残留 member
            // key——残留会让 ZADD 误判 existed（不进注册表，树/权威撕裂）。
            self.sync_member_keys_diff(
                TAG_ZSET,
                key,
                items,
                || {
                    self.shard_load(TAG_ZSET, key, zset_decode)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(_, m)| m)
                        .collect()
                },
                |m| member_key(TAG_ZSET, key, b'm', m),
                |it| member_key(TAG_ZSET, key, b'm', &it.1),
                |it| it.0.to_bits().to_be_bytes().to_vec(),
            );
            let r = self.shard_store(TAG_ZSET, key, items, zset_encode);
            if r.is_ok() {
                zset_tree_replace(self.engine, self.ns, key, items);
                // plan56 L2：整写收敛点同步刷新 pax 物化表（完整快照）
                pax_zset_refresh(self.engine, self.ns, key, items);
                // plan56 L2.5：落盘（目录未开 no-op；三重校验材料已就绪）
                pax_zset_flush(self.engine, self.ns, key, items.len());
            }
            r
        };
        drop(_g);
        r
    }
}
