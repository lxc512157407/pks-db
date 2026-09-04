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
OPS = ("insert", "select", "update", "delete")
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
6. 输出裸 JSON 数组（不要 markdown 围栏、不要解释文字），元素：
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
    """推演 steps，重算 verify 期望、修正 expect 语义。返回修正后 steps；不可修复抛异常。"""
    rows = []
    for i, step in enumerate(scenario.get("steps", [])):
        op = step.get("op")
        ctx = f"{scenario.get('id')}#step{i}"
        if op == "insert":
            for r in _rows_from_data(step.get("data")):
                dup = any(row.get("id") == r.get("id") for row in rows)
                if dup and step.get("expect") != "error":
                    step["expect"] = "error"
                    fixes.append(f"{ctx}: 重复主键应为 error，已修正")
                if not dup:
                    rows.append(dict(r))
        elif op in ("update", "delete"):
            filters = step.get("filters") or {}
            matched = [r for r in rows if _match(r, filters)]
            if not matched:
                # 0 行匹配的引擎语义（幂等成功 or 报错）未经校准——一律 any，禁止断言
                if step.get("expect") != "any" or "verify" in step:
                    fixes.append(f"{ctx}: {op} 0 行匹配 → expect=any（去 verify）")
                step["expect"] = "any"
                step.pop("verify", None)
            elif op == "update":
                for r in matched:
                    r.update(step.get("data") or {})
            else:  # delete：真正移除匹配行
                drop = {id(r) for r in matched}
                rows = [r for r in rows if id(r) not in drop]
        elif op == "select":
            filters = step.get("filters") or {}
            matched = [r for r in rows if _match(r, filters)]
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
        else:
            raise ValueError(f"{ctx}: 未知 op {op}")
    return scenario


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


def llm_generate(provider, k, temperature=0.9):
    cfg = PROVIDERS[provider]
    key = os.environ.get(cfg["key_env"], "")
    if not key:
        sys.exit(f"缺 {cfg['key_env']} 环境变量（夜窗免费窗内运行）")
    body = {
        "model": cfg["model"],
        "max_tokens": cfg["max_tokens"],
        "temperature": temperature,
        "messages": [
            {"role": "system", "content": "你是严谨的数据库测试工程师，只输出 JSON。"},
            {"role": "user", "content": PROMPT_TMPL.format(fields=json.dumps(FIELDS, ensure_ascii=False), k=k)},
        ],
    }
    req = urllib.request.Request(
        cfg["url"],
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {key}"},
    )
    with urllib.request.urlopen(req, timeout=180) as resp:
        payload = json.loads(resp.read().decode("utf-8"))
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
            validate_shape(raw, require_error=True)
            scenario = {
                "id": raw["id"],
                "stratum": "A4",
                "description": raw.get("description", ""),
                "fields": FIELDS,
                "steps": raw["steps"],
            }
            batch_fixes = []
            simulate_and_fix(scenario, batch_fixes)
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
    ap.add_argument("--out", default=str(FIXTURE_SCENARIOS))
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()

    if args.selftest:
        selftest()
        return
    seen = set()
    good_all, fix_all, rej = [], [], 0
    rounds = 0
    while len(good_all) < args.count and rounds < args.count * 3:
        rounds += 1
        print(f"▶ 第 {rounds} 轮调用 {args.provider}（目标 {args.count}，已有 {len(good_all)}）…")
        raw = llm_generate(args.provider, args.k)
        good, fixes, rejected = process_batch(raw if isinstance(raw, list) else [], seen)
        good_all += good
        fix_all += fixes
        rej += rejected
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    for sc in good_all[: args.count]:
        path = out_dir / f"{sc['id']}.json"
        path.write_text(json.dumps(sc, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"  ✓ 写入 {path}")
    print(f"完成：产出 {min(len(good_all), args.count)} / 拒绝 {rej} / 自动修正 {len(fix_all)} 处")
    for f in fix_all[:20]:
        print(f"  fix: {f}")


if __name__ == "__main__":
    main()
