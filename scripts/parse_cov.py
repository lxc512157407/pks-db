import json, sys

json_path = sys.argv[1] if len(sys.argv) > 1 else r"D:\pks-tmp\err-code-cov2.json"
with open(json_path, encoding="utf-16") as f:
    d = json.load(f)

for f in d["data"][0]["files"]:
    fn = f["filename"]
    if "response_error_code" in fn:
        s = f["summary"]
        total = s["lines"]["count"]
        covered = s["lines"]["covered"]
        pct = (covered / total * 100) if total > 0 else 0
        print(f"File: {fn}")
        print(f"Lines: {covered}/{total} = {pct:.1f}%")
        print(f"Regions: {s['regions']['covered']}/{s['regions']['count']}")
        print(f"Functions: {s['functions']['covered']}/{s['functions']['count']}")

        if covered < total:
            for seg in f.get("segments", []):
                if seg[2] == 0:
                    print(f"  Uncovered: line {seg[0]} col {seg[1]}")
