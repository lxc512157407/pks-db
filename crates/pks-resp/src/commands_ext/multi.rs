use super::*;
/// MULTI：开启连接级命令队列。已开启时再次 MULTI 报错（Redis 同款）。
pub(crate) fn cmd_multi(h: &crate::handlers::RespHandler) -> Reply {
    let mut g = h.multi.queue.lock();
    if g.is_some() {
        return Reply::err("MULTI calls can not be nested");
    }
    *g = Some(Vec::new());
    Reply::ok()
}

/// EXEC：原子顺序执行队列（Redis 事务无回滚——单命令失败不中断后续，
/// 每条独立返回）。队列已空/未开启报错；空事务返空数组（Redis 同款）。
///
/// 隔离性边界（诚实降级）：Redis 保证 EXEC 期间其他客户端命令不插队；
/// 本实现按顺序逐条应用引擎、跨连接不加锁——连接内顺序与入队序严格一致，
/// 跨连接并发写按引擎自身并发语义交错。BATCH-132 起 WATCH 乐观 CAS 支持：
/// EXEC 前比对 watch 快照，变化 ⇒ 回 null array；但校验与执行之间的
/// check-then-act 窗口仍存在（见 `crate::watch` 模块文档）。
pub(crate) fn cmd_exec(h: &crate::handlers::RespHandler) -> Reply {
    // 取队列后立即释放锁（递归 dispatch 不可持锁）
    let queue = h.multi.queue.lock().take();
    let Some(queue) = queue else {
        return Reply::err("EXEC without MULTI");
    };
    // BATCH-132：WATCH CAS 校验——任一被监视 key 的版本/flush 代数变化 ⇒
    // 放弃队列（Redis：EXEC 回 null array）。校验在任何队列命令执行之前。
    if crate::commands_ext::watch_aborted(h) {
        h.multi.watched.lock().clear();
        return Reply::NullArray;
    }
    // 排水标记：订阅态拦截在 EXEC 内不生效（见 MultiState.executing 注释）
    h.multi
        .executing
        .store(true, std::sync::atomic::Ordering::Release);
    let mut out = Vec::with_capacity(queue.len());
    for cmd in queue {
        // 必须走 handlers 完整分发（SET/GET/DEL 等原生分支命令不经过
        // commands_ext 的 fallback dispatch，走错入口会把它们判成 unknown）
        out.push(h.dispatch(&cmd));
    }
    h.multi
        .executing
        .store(false, std::sync::atomic::Ordering::Release);
    // 事务结束清 WATCH 集（Redis：EXEC 无论成败都清）
    h.multi.watched.lock().clear();
    Reply::Array(out)
}

/// DISCARD：放弃事务队列（BATCH-132：同时清 WATCH 集，Redis 语义）。
pub(crate) fn cmd_discard(h: &crate::handlers::RespHandler) -> Reply {
    h.multi.watched.lock().clear();
    match h.multi.queue.lock().take() {
        Some(_) => Reply::ok(),
        None => Reply::err("DISCARD without MULTI"),
    }
}

/// BATCH-132：`WATCH key [key...]` —— 记录各 key 的 (版本, flush 代数) 快照。
/// MULTI 开启后不允许（Redis："WATCH inside MULTI is not allowed"）。
pub(crate) fn cmd_watch(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if h.multi.queue.lock().is_some() {
        return Reply::err("WATCH inside MULTI is not allowed");
    }
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'watch'");
    }
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    let mut w = h.multi.watched.lock();
    for key in rest {
        w.insert((db, key.clone()), crate::watch::snapshot(db, key));
    }
    Reply::ok()
}

/// BATCH-132：`UNWATCH` —— 清空本连接 watch 集。
pub(crate) fn cmd_unwatch(h: &crate::handlers::RespHandler) -> Reply {
    h.multi.watched.lock().clear();
    Reply::ok()
}

/// BATCH-132：EXEC 前 CAS 校验——任一 watch 快照与当前版本不符 ⇒ abort。
pub(crate) fn watch_aborted(h: &crate::handlers::RespHandler) -> bool {
    let w = h.multi.watched.lock();
    w.iter()
        .any(|((db, key), snap)| crate::watch::snapshot(*db, key) != *snap)
}

