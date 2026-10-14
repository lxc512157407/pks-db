# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-8 多入口判决（零增益 + QPS 坍缩）+ 图缓存基建入账
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**精修定性：无效杠杆（干净负结果），env 口保留供复现验证；1M 破局仍收敛于长程图结构改造（新战役）。教训入 SOP：跨杠杆对比必须同参数基线，'基线数字'必须当日重测不可凭记忆引用（铁律'先验证再断言'的测量版）**"
new = "**精修定性：无效杠杆（干净负结果），env 口保留供复现验证；1M 破局仍收敛于长程图结构改造（新战役）。教训入 SOP：跨杠杆对比必须同参数基线，'基线数字'必须当日重测不可凭记忆引用（铁律'先验证再断言'的测量版）**。**🟢-8 多入口搜索终判（2026-10-15，SIFT1M_DISKANN_ENTRIES env 口）**：黄金比例散布额外入口+独立束合并（在线 graph.search() 路径，beam_query_from_entry 提取；默认 1 逐位原行为；建图期 search_with_pq 同构改造 beam_from_entry）。**@100k/R=96（图缓存分钟级扫描）：ENTRIES=1→98.61/QPS 1787、4→98.61/QPS 505、8→98.63/QPS 259、16→98.63/QPS 133——零实质增益（+0.02pt）且 QPS 线性坍缩（每入口成本线性叠加）**。归因：L=300 深池已覆盖全部可达盆地（98.6 域饱和），单入口贪心在 100k 域没有盲区；1M 域多入口未测（按 1M 缺口=长程结构归因预期同样无效，不烧 7h 验证）。**多入口定性：无效杠杆，env 口保留；1M 破局仍唯一收敛于长程图结构改造（层级图/增量精修图）**。图缓存基建同批就绪：save/load_graph_cache 紧凑二进制（46MB@100k）+ GRAPH_CACHE env 口，修复三 bug（header u64 错位/let m 重复读/rerank vectors 表漏填），命中 0.1s 逐位无损——搜索侧杠杆实验从 ~520s/轮降至 ~1.6s/轮（325× 提速），后续杠杆扫描成本归零"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('G8 verdict backfilled')
