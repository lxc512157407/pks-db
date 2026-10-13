# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 架构战役 16bit 码字终判（u16 基础设施入库 + CENT 判决）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**架构战役剩余路径：16bit 码字（每段两字节 65536 质心，内存×2）与 SSD 两级（布局改造）**，均为大改造按长期战役节奏"
new = "**架构战役剩余路径：16bit 码字（每段两字节 65536 质心，内存×2）与 SSD 两级（布局改造）**，均为大改造按长期战役节奏。**16bit 码字已实现并判决（2026-10-13）**：u16 码全链迁移（codec 四签名 encode/encode_batch/asymmetric_distance/distance_with_table + VamanaNode.pq_code + pq_distance/search_with_pq，PqCodec::new 增 SIFT1M_DISKANN_CENT 质心数 env 口 1..=65536 钳制默认 256）；diskann 35 测绿 + 默认回归逐位一致（74.92/90.46，CENT=256 时 u16 为零成本换型）。**CENT=65536 判决：@20k build 536s（18× 代价）纯 PQ 89.72%/QPS 121——质心饥饿（k_init=min(k,n)=20000 <65536，4.5 万质心为补零无信息）；@100k（样本可全铺质心）判决结果：__CENT100K__**。终判归因与路径见判决数字落定后的回填"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('16bit infrastructure + 20k verdict scaffolded (100k pending)')
