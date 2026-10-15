# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-12 终判 + SSD 定位更正 + 七役全终账
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = 'GLOBAL_POOL 口保留（正收益方向但幅度 <0.2pt，默认关）'
new = ('GLOBAL_POOL 口保留（正收益方向但幅度 <0.2pt，默认关）。'
 '**🟢-12 多起点分片建图终判（2026-10-16，SIFT1M_DISKANN_SHARDS + SIFT1M_DISKANN_SHARD_GLOBAL_ROUNDS env 口）**：'
 '按 idx 均分 K 片、每片以片首为独立 entry 跑完整 optimize（片内贪心不被全局视野拉偏）、全局 alpha=1.2 轻衔接。'
 '**判决：@100k/SHARDS=8 rerank 98.47（−0.14）下坡场符合预期；@1M/SHARDS=8（build 21606s）rerank 70.49（vs 79.73 基线 −9.2pt 剧降）/ 纯 PQ 56.60（−5pt）——路径②重创关闭，非持平是实质退化**。'
 '归因（兼修正 G8-G11 的"跨盆地"措辞）：SIFT1M 均匀分布无真盆地结构，按 id 分片切断自然邻域，片内小图边质量崩塌且跨片衔接补不回——'
 '"盆地假说"在此数据集不成立，真实机理=贪心视野半径不足但无盆地结构可利用，分片两头落空。'
 '**建图器侧至此全部试毕（①候选池②分片均判负）。SSD 两级定位更正（2026-10-16 用户质询触发）**：'
 '此前将③SSD 与②并列为"破局路径"不准确——③是**容量扩展路径**（DRAM 放 PQ 码 + SSD 放全精度向量与邻接表按需扇区读，用磁盘换内存，论文实战 10 亿级），'
 '**与 recall 缺口正交**（同图结构挪磁盘不改善 beam 可达域，且扇区读数约束使调参更紧）；当前 1M 全索引 <500MB 距内存墙两个数量级，无容量压力。'
 '**裁定：SSD 两级不立项，挂两个触发条件**——①语料规模 ≥10M 向量（内存墙真实出现）②嵌入式/边缘形态需在 GB 级内存跑向量检索（五形态真实需求预告）。'
 '**七役全终账（🟢-6~12，2026-10-08~16 八天）：1M 42.47%→80.37%（u8+R96 现役口径）+37.9pt；十五杠杆全判决（5 正收益 10 干净负结果）；'
 '十四 env 诊断口；三张图缓存（20k/100k/1M）；0.85 门未达且破局路径全部关闭——PQ 单字节 Vamana 单层架构在 SIFT1M 的天花板实证 ≈80%，'
 '再向上需非 Vamana 架构（HNSW 族多层层级/学习索引）或生产级实现差距排查（与论文参照实现的逐组件对照），均超本战役范畴，登记为独立战役。本战役（BATCH-56 vector 域）收官**')
assert old in s, 'anchor missing'
s = s.replace(old, new, 1)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('G12 verdict + SSD correction + campaign finale finalized')
