#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""LLM-E2E 合并战役·出题官（plan47 B4 §2.1 生成层）

LLM 只负责产语料文件，执行判卷归 tests/llm_e2e_merged_tests.rs（解耦）。
本脚本=生成+校验+自动修正的独立环节，纯 stdlib，零 cargo 依赖。

固定表结构（约束生成空间保模拟器可靠）：
    id I64 主键 / amount I64 可空 / memo String 可空

用法：
    python scripts/llm_e2e_gen.py --selftest              # 无 key 自检（模拟器+校验器闭环）
    python scripts/llm_e2e_gen.py --count 6               # 夜窗生成，GLM 免费窗（需 GLM_API_KEY）
    python scripts/llm_e2e_gen.py --count 3 --provider stepfun   # StepFun 套餐端点（plan41 同款）

纪律：白天禁止 DeepSeek；GLM 仅 23:00-9:00 免费窗量产（2026-09-03~09-20）。
产物：tests/fixtures/llm_e2e/scenarios/llmgen_*.json（runner lint 兜底）。
"""
import argparse
import hashlib
import json
import os
import re
import sys
import urllib.request
from pathlib import Path

FIXTURE_SCENARIOS = Path("tests/fixtures/llm_e2e/scenarios")
FIELDS = [
    {"name": "id", "type": "I64", "primary_key": True, "nullable": False},
    {"name": "amount", "type": "I64", "nullable": True},
    {"name": "memo", "type": "String", "nullable": True},
]
OPS = ("insert", "bulk_insert", "select", "update", "delete", "upsert", "begin", "commit", "rollback")
KNOWN_TYPES = ("I64", "F64", "String", "Bool")

PROMPT_TMPL = """你是数据库测试用例生成器。针对固定表结构生成 {k} 个互相独立的操作序列测试场景。
表结构（所有场景固定用这套字段）：
{fields}

步骤词汇表（每步一个 JSON 对象）：
- {{"op":"insert","data":<对象或对象数组>}}            插入（id 重复必报错）
- {{"op":"select","filters":{{...}},"verify":{{...}}}}  查询
- {{"op":"update","filters":{{...}},"data":{{...}}}}    更新（PATCH 合并；filters 匹配多行则全改）
- {{"op":"delete","filters":{{...}}}}                  删除
verify 判据（与行序无关）：{{"kind":"row_count","equals":N}} / {{"kind":"sum","column":"amount","equals":N}} / {{"kind":"field_equals","column":"memo","value":X}}

硬性规则：
1. 数值只用 -1000..1000 的小整数（保证算术可验）。
2. 每个场景 ≥1 个 sum 或 row_count 守恒校验；≥1 个重复主键 insert 且写 "expect":"error"。
3. 禁止：时间相关、并发、行序假设、update/delete 匹配 0 行的断言（这类步骤不要写 filters 必空的 delete）。
4. sum 列所在行 amount 不得为 null。
5. 场景要像一个小业务流（建单→改单→撤单→对账），步骤 5~10 步。
6. "expect" 只能取 "ok"、"error"、"any" 三者之一，省略即 "ok"；所有 data 里的行都必须含整数 id 字段；不得发明字段 vocabulary 之外的新操作。
7. update 必须带非空 filters（空 filters 触发全表保护被拒）。
8. delete 步骤必须带意图标签："meta":{{"why":"<蛇形标签>"}}（如 cancel_order/purge_sku），否则被意图门拒绝。
9. 输出裸 JSON 数组（不要 markdown 围栏、不要解释文字），元素：
{{"id":"<英文蛇形唯一id>","description":"<一句话>","steps":[...]}}

表内初始无需数据，一切靠 steps 自己 insert。
"""


# ── 模拟器 oracle：对受限词汇表逐步推演，重算/修正期望 ──

def _match(row, filters):
    return all(row.get(k) == v for k, v in filters.items())


def _rows_from_data(data):
    items = data if isinstance(data, list) else [data]
    return [r for r in items if isinstance(r, dict)]


def simulate_and_fix(scenario, fixes):
    """推演 steps，重算 verify 期望、修正 expect 语义。

    事务模型（dict 覆盖式，与引擎实测行为对齐）：
    - committed: pk→row 已提交状态
    - buffer: pk→row|None 事务内写（None=删除标记）；begin 开、commit 合并、rollback 丢弃
    - 可见集 = committed 未被 buffer 覆盖者 + buffer 中非 None 项（读己之写）
    - upsert 天然支持复活（buffer 覆盖 tombstone）
    """
    committed = {}
    buffer = {}
    txn = False

    def visible_map():
        out = {}
        for pk, row in committed.items():
            if pk not in buffer:
                out[pk] = row
        for pk, row in buffer.items():
            if row is not None:
                out[pk] = row
        return out

    for i, step in enumerate(scenario.get("steps", [])):
        op = step.get("op")
        ctx = f"{scenario.get('id')}#step{i}"
        if op == "begin":
            if txn:
                raise ValueError(f"{ctx}: 嵌套 begin 不支持")
            txn, buffer = True, {}
            continue
        if op in ("commit", "rollback"):
            if op == "commit":
                committed.update(buffer)
                committed = {k: v for k, v in committed.items() if v is not None}
            buffer, txn = {}, False
            continue
        if op in ("insert", "bulk_insert", "upsert"):
            vis = visible_map()
            for r in _rows_from_data(step.get("data")):
                pk = r.get("id")
                dup = pk in vis
                if op == "upsert":
                    merged = {**vis[pk], **r} if dup else dict(r)
                    if dup and step.get("expect") == "error":
                        fixes.append(f"{ctx}: upsert 已存在行不应标 error，已修正为 ok")
                    step["expect"] = "ok"
                    if txn:
                        buffer[pk] = merged
                    else:
                        committed[pk] = merged
                    continue
                if dup:
                    if step.get("expect") != "error":
                        step["expect"] = "error"
                        fixes.append(f"{ctx}: 重复主键应为 error，已修正")
                    continue
                # 反向修正：非重复插入不会报错（引擎实测放行）
                if step.get("expect") == "error":
                    fixes.append(f"{ctx}: 非重复插入误标 error → 修正为 ok")
                    step["expect"] = "ok"
                if txn:
                    buffer[pk] = dict(r)
                else:
                    committed[pk] = dict(r)
            continue
        if op in ("update", "delete"):
            filters = step.get("filters") or {}
            # 确定性防御（引擎实证）：空 filters 的 update/delete 触发全表保护，一律拒绝
            if not filters:
                kind_cn = "更新" if op == "update" else "删除"
                if step.get("expect") != "error":
                    fixes.append(f"{ctx}: 空 filters {kind_cn}触发全表保护 → expect=error")
                step["expect"] = "error"
                step.pop("verify", None)
                continue
            vis = visible_map()
            matched = {pk: r for pk, r in vis.items() if _match(r, filters)}
            if not matched:
                if step.get("expect") != "any" or "verify" in step:
                    fixes.append(f"{ctx}: {op} 0 行匹配 → expect=any（去 verify）")
                step["expect"] = "any"
                step.pop("verify", None)
            else:
                # 匹配到行的 update/delete 会实际生效——误标 error 一律修正为 ok
                if step.get("expect") == "error":
                    fixes.append(f"{ctx}: {op} 匹配 {len(matched)} 行会生效，误标 error → 修正为 ok")
                    step["expect"] = "ok"
                if op == "update":
                    merge = step.get("data") or {}
                    for pk, row in matched.items():
                        merged = {**row, **merge}
                        if txn:
                            buffer[pk] = merged
                        else:
                            committed[pk] = merged
                else:
                    for pk in matched:
                        if txn:
                            buffer[pk] = None
                        else:
                            committed.pop(pk, None)
            continue
        if op == "select":
            filters = step.get("filters") or {}
            # select 的行缺失语义由 verify 表达，误带 error 期望一律修正
            if step.get("expect") == "error":
                fixes.append(f"{ctx}: select 误带 error 期望 → 修正为 ok")
                step["expect"] = "ok"
            vis = visible_map()
            matched = [r for r in vis.values() if _match(r, filters)]
            verify = step.get("verify")
            if not verify:
                raise ValueError(f"{ctx}: select 必须带 verify")
            kind = verify.get("kind")
            if kind == "row_count":
                truth = len(matched)
                if verify.get("equals") != truth:
                    fixes.append(f"{ctx}: row_count {verify.get('equals')}→{truth}")
                    verify["equals"] = truth
            elif kind == "sum":
                col = verify.get("column")
                if any(r.get(col) is None for r in matched):
                    raise ValueError(f"{ctx}: sum 列 {col} 含 null，删除该步")
                truth = sum(int(r[col]) for r in matched)
                if verify.get("equals") != truth:
                    fixes.append(f"{ctx}: sum {verify.get('equals')}→{truth}")
                    verify["equals"] = truth
            elif kind == "field_equals":
                if len(matched) != 1:
                    raise ValueError(f"{ctx}: field_equals 需恰 1 行匹配，实际 {len(matched)}")
                truth = matched[0].get(verify.get("column"))
                if verify.get("value") != truth:
                    fixes.append(f"{ctx}: field_equals {verify.get('value')!r}→{truth!r}")
                    verify["value"] = truth
            else:
                raise ValueError(f"{ctx}: 未知 verify kind {kind}")
            continue
        raise ValueError(f"{ctx}: 未知 op {op}")
    return committed


def synthesize_dup_error(scenario, committed, fixes):
    """A4 规则合成：场景缺重复主键 error 步时，从最终存量行确定性合成一个。

    弱模型记不住的规则由 oracle 补——机械合成比拒绝浪费整场景更可靠，
    且 id 取自场景既有行，重复必然成立。
    """
    has_err = any(s.get("op") == "insert" and s.get("expect") == "error"
                  for s in scenario.get("steps", []))
    if has_err or not committed:
        return False
    victim = next(iter(committed))
    scenario["steps"].append({
        "op": "insert",
        "data": {"id": victim, "amount": 1},
        "expect": "error",
    })
    fixes.append(f"合成重复主键步骤（id={victim}，A4 规则）")
    return True


def validate_shape(scenario, require_error=False):
    """结构校验（与 runner lint 同规则子集）。A4 业务流场景要求含 error 期望。"""
    if not scenario.get("id") or not re.fullmatch(r"[a-z0-9_]+", scenario["id"]):
        raise ValueError("id 缺失或非蛇形")
    steps = scenario.get("steps")
    if not isinstance(steps, list) or len(steps) < 3:
        raise ValueError("steps 需 ≥3 步")
    has_conservation = has_error = False
    for step in steps:
        if step.get("op") not in OPS:
            raise ValueError(f"未知 op {step.get('op')}")
        if step.get("expect", "ok") not in ("ok", "error", "any"):
            raise ValueError("expect 越界")
        if step.get("expect") == "error":
            has_error = True
        verify = step.get("verify")
        if verify:
            if verify.get("kind") not in ("row_count", "sum", "field_equals"):
                raise ValueError(f"未知 verify {verify.get('kind')}")
            has_conservation = True
        if step.get("op") == "insert":
            for r in _rows_from_data(step.get("data", [])):
                if not isinstance(r.get("id"), int):
                    raise ValueError("insert 行 id 必须是整数")
    if not has_conservation:
        raise ValueError("缺守恒校验（row_count/sum）")
    if require_error and not has_error:
        raise ValueError("A4 场景缺 error 期望（重复主键）")


# ── LLM 调用（OpenAI 兼容协议） ──

PROVIDERS = {
    "glm": {
        "url": "https://open.bigmodel.cn/api/paas/v4/chat/completions",
        "key_env": "GLM_API_KEY",
        "model": "glm-5.3-flash",
        "max_tokens": 8192,
    },
    "stepfun": {
        # plan41 P6 套餐端点；reasoning 系列 max_tokens 须给足（§9.4 教训）
        "url": "https://api.stepfun.com/step_plan/v1/chat/completions",
        "key_env": "STEPFUN_API_KEY",
        "model": "step-3.7-flash",
        "max_tokens": 16384,
    },
}


def _load_env_local(path=".env.local"):
    """读本地未入库密钥文件（KEY=VALUE 行）；环境变量优先于文件。"""
    p = Path(path)
    if not p.exists():
        return
    for line in p.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            k, _, v = line.partition("=")
            os.environ.setdefault(k.strip(), v.strip())


REFERENCE_EXAMPLE = json.dumps({
    "id": "demo_order_flow",
    "description": "订单创建→改单→撤单→对账",
    "steps": [
        {"op": "insert", "data": [{"id": 1, "amount": 100, "memo": "o1"}, {"id": 2, "amount": 50, "memo": "o2"}]},
        {"op": "insert", "data": {"id": 1, "amount": 1}, "expect": "error"},
        {"op": "update", "filters": {"id": 1}, "data": {"amount": 80}},
        {"op": "select", "filters": {"id": 1}, "verify": {"kind": "field_equals", "column": "amount", "value": 80}},
        {"op": "delete", "filters": {"id": 2}, "meta": {"why": "cancel_order"}},
        {"op": "select", "filters": {}, "verify": {"kind": "row_count", "equals": 1}},
        {"op": "select", "filters": {}, "verify": {"kind": "sum", "column": "amount", "equals": 80}},
    ],
}, ensure_ascii=False, indent=1)


def llm_generate(provider, k, temperature=0.9, model=None):
    cfg = dict(PROVIDERS[provider])
    _load_env_local()
    key = os.environ.get(cfg["key_env"], "")
    if not key:
        sys.exit(f"缺 {cfg['key_env']} 环境变量（或 .env.local 本地文件）")
    if model:
        cfg["model"] = model
    body = {
        "model": cfg["model"],
        "max_tokens": cfg["max_tokens"],
        "temperature": temperature,
        "messages": [
            {"role": "system", "content": "你是严谨的数据库测试工程师，只输出 JSON。"},
            {"role": "user", "content": PROMPT_TMPL.format(fields=json.dumps(FIELDS, ensure_ascii=False), k=k)
             + "\n\n=== 参考范例（严格模仿此结构与字段用法，改出 k 个不同业务流）===\n" + REFERENCE_EXAMPLE},
        ],
    }
    req = urllib.request.Request(
        cfg["url"],
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {key}"},
    )
    import time
    last_err = None
    for attempt in range(4):  # 429/5xx 指数退避：5s/20s/60s
        try:
            with urllib.request.urlopen(req, timeout=180) as resp:
                payload = json.loads(resp.read().decode("utf-8"))
            break
        except urllib.error.HTTPError as e:
            last_err = e
            if e.code in (429, 500, 502, 503, 504) and attempt < 3:
                wait = int(e.headers.get("Retry-After") or (5 * (4**attempt)))
                print(f"  HTTP {e.code}，退避 {wait}s（第 {attempt + 1}/3 次重试）")
                time.sleep(wait)
                continue
            raise
        except urllib.error.URLError as e:
            last_err = e
            if attempt < 3:
                wait = 5 * (4**attempt)
                print(f"  网络错误，退避 {wait}s（第 {attempt + 1}/3 次重试）")
                time.sleep(wait)
                continue
            raise
    else:
        raise RuntimeError(f"重试耗尽: {last_err}")
    text = payload["choices"][0]["message"]["content"]
    text = re.sub(r"^```(?:json)?|```$", "", text.strip(), flags=re.M).strip()
    start, end = text.find("["), text.rfind("]")
    if start < 0 or end < 0:
        raise ValueError("LLM 输出无 JSON 数组")
    return json.loads(text[start : end + 1])


# ── 主流程 ──

def process_batch(raw_list, seen):
    """校验+自动修正+去重。返回 (合格场景, 修正日志, 拒绝数)。"""
    good, fixes, rejected = [], [], 0
    for raw in raw_list:
        try:
            validate_shape(raw, require_error=False)
            scenario = {
                "id": raw["id"],
                "stratum": "A4",
                "description": raw.get("description", ""),
                "fields": FIELDS,
                "steps": raw["steps"],
            }
            batch_fixes = []
            committed = simulate_and_fix(scenario, batch_fixes)
            synthesize_dup_error(scenario, committed, batch_fixes)
            validate_shape(scenario, require_error=True)
            sig = hashlib.sha256(
                json.dumps(scenario["steps"], sort_keys=True, ensure_ascii=False).encode()
            ).hexdigest()[:12]
            if sig in seen:
                rejected += 1
                continue
            seen.add(sig)
            scenario["id"] = f"llmgen_{sig}_{scenario['id']}"[:80]
            good.append(scenario)
            fixes.extend(batch_fixes)
        except (ValueError, KeyError, TypeError) as e:
            print(f"  ✗ 拒绝：{e}")
            rejected += 1
    return good, fixes, rejected


def selftest():
    """无 key 闭环：①既有 fixtures 过校验器（须原样通过）②内嵌坏样本过自动修正。"""
    print("== selftest 1: 既有 fixtures 过结构校验+模拟器零修正 ==")
    for path in sorted(FIXTURE_SCENARIOS.glob("*.json")):
        data = json.loads(path.read_text(encoding="utf-8"))
        validate_shape(data)
        # 完整模拟器复核（期望值应与模拟一致 → 零修正）
        fixes = []
        simulate_and_fix(data, fixes)
        assert not fixes, f"{path.name} 期望值与模拟器不符：{fixes}"
        print(f"  ✓ {path.name}")
    print("== selftest 2: 坏样本自动修正 ==")
    bad = {
        "id": "bad_sample",
        "steps": [
            {"op": "insert", "data": [{"id": 1, "amount": 10}, {"id": 2, "amount": 32}]},
            {"op": "insert", "data": {"id": 1, "amount": 5}},                      # 重复主键未标 error
            {"op": "update", "filters": {"id": 424242}, "data": {"amount": 1}, "expect": "ok"},  # 0 行匹配
            {"op": "select", "filters": {}, "verify": {"kind": "row_count", "equals": 99}},      # 行数错
            {"op": "select", "filters": {}, "verify": {"kind": "sum", "column": "amount", "equals": 7}},  # 和错
        ],
    }
    fixes = []
    simulate_and_fix(bad, fixes)
    validate_shape(bad)
    assert bad["steps"][1]["expect"] == "error", "dup pk 未修正"
    assert bad["steps"][2]["expect"] == "any", "0 行 update 未改 any"
    assert bad["steps"][3]["verify"]["equals"] == 2, "row_count 未重算为 2"
    assert bad["steps"][4]["verify"]["equals"] == 42, "sum 未重算为 42"
    for f in fixes:
        print(f"  ✓ {f}")
    print("selftest 通过：模拟器 oracle + 自动修正闭环可用")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[1])
    ap.add_argument("--count", type=int, default=6, help="目标场景数")
    ap.add_argument("--k", type=int, default=3, help="每次 LLM 调用生成场景数")
    ap.add_argument("--provider", choices=sorted(PROVIDERS), default="glm")
    ap.add_argument("--model", default=None, help="覆盖 provider 默认模型（如 glm-4-flash 常免档）")
    ap.add_argument("--out", default=str(FIXTURE_SCENARIOS))
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()

    if args.selftest:
        selftest()
        return
    seen = set()
    good_all, fix_all, rej = [], [], 0
    rounds = 0
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    while len(good_all) < args.count and rounds < args.count * 6:
        rounds += 1
        print(f"▶ 第 {rounds} 轮调用 {args.provider}（目标 {args.count}，已有 {len(good_all)}）…")
        # 轮次级容错：malformed JSON/网络异常记一轮失败，继续下一轮（产出即时落盘不丢）
        try:
            raw = llm_generate(args.provider, args.k, model=args.model)
            good, fixes, rejected = process_batch(raw if isinstance(raw, list) else [], seen)
        except Exception as e:
            print(f"  ✗ 本轮失败：{e}")
            rej += 1
            continue
        good_all += good
        fix_all += fixes
        rej += rejected
        for sc in good:
            path = out_dir / f"{sc['id']}.json"
            path.write_text(json.dumps(sc, ensure_ascii=False, indent=2), encoding="utf-8")
            print(f"  ✓ 写入 {path.name}")
    print(f"完成：产出 {min(len(good_all), args.count)} / 拒绝 {rej} / 自动修正 {len(fix_all)} 处")
    for f in fix_all[:20]:
        print(f"  fix: {f}")


if __name__ == "__main__":
    main()
