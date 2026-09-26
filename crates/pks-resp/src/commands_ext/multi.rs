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
/// 跨连接并发写按引擎自身并发语义交错。WATCH 级 CAS 不支持（显式报错）。
pub(crate) fn cmd_exec(h: &crate::handlers::RespHandler) -> Reply {
    // 取队列后立即释放锁（递归 dispatch 不可持锁）
    let queue = h.multi.queue.lock().take();
    let Some(queue) = queue else {
        return Reply::err("EXEC without MULTI");
    };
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
    Reply::Array(out)
}

/// DISCARD：放弃事务队列。
pub(crate) fn cmd_discard(h: &crate::handlers::RespHandler) -> Reply {
    match h.multi.queue.lock().take() {
        Some(_) => Reply::ok(),
        None => Reply::err("DISCARD without MULTI"),
    }
}
