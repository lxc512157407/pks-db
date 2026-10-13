# -*- coding: utf-8 -*-
# 一次性补丁：BATCH-56 🟢-6 16bit 码字判决回填（+14pt 纯 PQ / 30× 代价）
import io

p = 'docs/audit/BATCH-56.md'
s = io.open(p, encoding='utf-8', newline='').read()
old = "**CENT=65536 判决：@20k build 536s（18× 代价）纯 PQ 89.72%/QPS 121——质心饥饿（k_init=min(k,n)=20000 <65536，4.5 万质心为补零无信息）；@100k（样本可全铺质心）判决结果：__CENT100K__**。终判归因与路径见判决数字落定后的回填"
new = "**CENT=65536 判决：@20k build 536s（18× 代价）纯 PQ 89.72%/QPS 121——质心饥饿（k_init=min(k,n)=20000 <65536，4.5 万质心为补零无信息）；@100k（样本可全铺质心）判决：build 8580s（30× 代价）/ 纯 PQ 88.93%（vs u8 74.92，**+14pt 实质收益**）/ rerank 90.38 持平 / QPS 109（18× 慢）**。归因链闭合：u8→u16 的精度收益为真（质心铺满后每段量化分辨率 256→65536，MSE 实质下降——与 M 加倍实验的'MSE 不变量'结论自洽：那次是码字分配维度变，这次是总码长 8→16bit 变）；代价为真（kmeans O(n·k·dim·iters)≈6.5e12 flop，100k 档 8580s，1M 档外推 ~24h 不可用作默认）。**定档：CENT 默认维持 256；65536 档经 env 口 opt-in，适用场景=小语料（≤10 万级）+召回极限优先+离线建图可接受小时级；SIFT1M 现役口径不切换**。1M 档 65536 质心训练外推 ~24h + 需≥65 万样本铺满——1M 语料恰好够铺，但训练时长不可行，除非 kmeans 降采样训练（设计保留：codebook 只需代表性样本，10 万抽样训练后 encode 全量，未来战役可试）。架构战役终账：OPQ 旋转（对 SIFT 负收益，关闭）+ 16bit 码字（+14pt 真收益，代价不可用作默认，env 口入库）+ SSD 两级（未动）"
assert old in s, 'anchor missing'
s = s.replace(old, new)
io.open(p, 'w', encoding='utf-8', newline='').write(s)
print('16bit verdict backfilled')
