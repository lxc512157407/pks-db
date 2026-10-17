# BATCH-84：v8 全量跑批（B80/83 除法三态 + B86 池化后的全量基线）

> 2026-10-18 凌晨完成。exe 基线：3afdad5df（B86 池化 + merge 3fc0711ae 完整 gate 链），
> 干净 worktree 构建（避同事 WIP 中间态污染，B83 附录教训）。

## 一、v7 → v8 总账对拍

| 口径 | v7（B79 时点） | v8（B80/83/86 后） | Δ |
|---|---|---|---|
| 文件 | 622/622 | 622/622 | — |
| 查询 | 5,728,944 | 5,725,276 | -3,668（runner 计数口径差） |
| pass | 99.9153% | **99.9358%** | +0.0205pt |
| exec_err | 1,650 | **218** | **-1,432（-87%）** |
| mismatch | 67 | 328 | +261（见定性②） |

## 二、增量定性

1. **err -87%**：B80 动态除法三态改写（55 条族）+ B81 深度/链 gate + B83 subquery/除零
   补钉的全量兑现。剩余 218 err/108 文件分布：
   - `Max expression depth`（条目 350）：上游 DF 解析器 250 AST 上限，v9 链段实验
     证明文本级改写无法根治（BATCH-83 附录），挂账上游；
   - `GROUP BY 自由列`（26）+ `duplicate field`（18）+ `Projections unique`（8）：
     已知残留矿位，下批目标；
   - `Divide by zero`（~18）：**改写器覆盖面外的整数除零**（literal 分母为 0 的
     语句族 wrap_int_div_truncate 未包住——B87 候选）。
2. **mm +261 全部集中在 index/random/* 30 文件**：v7 时代已定性的 rowsort text
   序语料过期族（pinned 期望按旧序，非引擎回归）。**非 index/random 文件 mm=0**
   ——除法族改写零 mm，B80 语义正确性全量验证通过。
3. expr 系局部与 B83 验收逐文件一致（expr_0: 4, expr_16: 6, expr_91: 2 …）。

## 三、跑批事故时间线（5 次外部杀 + 2 次装置坑）

| 时点 | 事件 | 处置 |
|---|---|---|
| 14:30 | @all 单进程起跑 | — |
| 15:07 | **第 3 次外部杀**（100/622，无 panic 无 OOM，同 v7 模式） | 快照 75 文件在 |
| 16:00 | PS 分批 18 批 | 8 批 startup_halt（同事构建压内存 <8GB 门）；批号字典序乱 |
| 20:15 | python 驱动 v8r 系重跑 | 健康 |
| 01:05 | **第 5 次外部杀**（v8r9 中途） | done 集重建 |
| 02:40 | v8r tag 撞名 bug（旧目录全 skip 假完成） | 换 tag v8s |
| 04:53 | **v8s 全部完成，622/622 覆盖** | 本登记 |

方法论沉淀：①PS 批驱动两坑（字典序批号 + env 传递不稳）——跨进程批驱动一律用
python subprocess；②批 tag 必须含随机/时间后缀防目录撞名；③runner 内存门 8GB
与同事构建白天冲突，全量跑批放夜间窗口（0 点后零熔断）。

## 四、下批矿位（B87 候选）

1. 整数除零族（wrap_int_div_truncate 补 literal-0 分母分支）
2. GROUP BY 自由列 26 条
3. duplicate field 18 条
4. 语料勘误：index/random rowsort 30 文件 328 条（pinned 重录）+ v7_corpus_fixups 18 条

## 台账锚点

- 全量合账：`target/v8_final.py` 输出（622 文件五源合并：all-partial + b[0-9] + v8r* + v8s*）
- v8s 终批：`target/slt-ledger-v8-v8s4/`（04:53）
