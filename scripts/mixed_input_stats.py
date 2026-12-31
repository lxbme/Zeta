"""Score offline mixed_input replays. A full audit fails on any unmet target.

Run 'cargo run --release -p zeta-cli --example mixed_input > target/mixed.json'
then 'python3 scripts/mixed_input_stats.py target/mixed.json'. With --baseline
the exit status tracks regressions. Use --guards-only for mock CI controls.
"""
import argparse
import json
import unicodedata
from collections import Counter
from pathlib import Path

MODES = ("stream_replace", "preedit_popup")
ERROR_RATES = {
    "English without Han": "English converted to Han",
    "prefix intact": "Existing text damaged",
    "literals intact": "Protected text changed",
}


def load(path):
    report = json.loads(path.read_text(encoding="utf-8"))
    rows = {r["case"]["id"]: r for r in report["rows"]}
    if report["version"] != 1 or not rows or len(rows) != len(report["rows"]):
        raise ValueError(f"{path}: invalid version, empty report or duplicate case id")
    return report["backend"], rows


def check_baseline(backend, rows, path):
    old_backend, old = load(path)
    if old_backend != backend:
        raise ValueError("Backend or dictionary changed. Replay both builds with the same assets.")
    for key, row in old.items():
        if key not in rows or row["case"] != rows[key]["case"]:
            raise ValueError(f"{key}: missing or changed case. Replay both builds with the same corpus.")
    return old


def literals_intact(text, literals):
    # Preserve exact spelling and order, including repeated identifiers.
    start = 0
    for literal in literals:
        index = text.find(literal, start)
        if index < 0:
            return False
        start = index + len(literal)
    return True


def checks(case, result):
    """Only include applicable checks. True always means the desired outcome."""
    prefix = case["prefix"]
    text = result["text"].removeprefix(prefix)
    committed = result["text"] == prefix + result["expected"] and not result["pending"]
    tests = {"exact": committed and not result["damaged"]}
    if prefix:
        tests["prefix intact"] = not result["damaged"]
    if case["protect"]:
        tests["literals intact"] = literals_intact(text, case["protect"])
    if case["id"].startswith("english."):
        # A consumed confirmation space is distinct from converting e.g. "he" to 和.
        tests["English without Han"] = not any(
            unicodedata.name(c, "").startswith(("CJK UNIFIED IDEOGRAPH", "CJK COMPATIBILITY IDEOGRAPH"))
            for c in text
        )
        tests["English exact"] = committed
    if case["id"].startswith("zh."):
        # These cases consist of a single reading and one Space, no selection.
        # Stream mode ranks on the boundary, so measure the actual first commit.
        tests["Chinese first commit"] = committed
    if case["previous"] is not None:
        source = result["previous"]
        for name, field in (("previous_expected", "text"), ("previous_active", "active")):
            if case[name] is not None:
                tests["source " + field] = source[field] == case[name]
    if case["undo"] is not None and committed:
        undo = result["undo"]
        tests["exact undo"] = bool(
            undo and undo["flipped"] and not undo["pending"]
            and undo["text"] == prefix + case["undo"] and not result["damaged"]
        )
    tests["exact"] = all(tests.values())
    return tests


def failure(case, result, tests):
    failed = [ERROR_RATES.get(name, name) for name, ok in tests.items() if not ok and name != "exact"]
    if result["damaged"]:
        failed.append("invalid deletion")
    diff = f"{result['text']!r} (wanted {case['prefix'] + result['expected']!r})"
    if result["pending"]:
        diff += f" pending={result['pending']!r}"
    if "exact undo" in failed:
        diff += f" undo={result['undo']!r} (wanted {case['prefix'] + case['undo']!r})"
    if case["previous"] is not None:
        diff += f" source={result['previous']!r}"
    return f"  {case['id']} [{', '.join(failed) or 'text'}] {diff}"


def summarize(rows, old, mode):
    total, passed = Counter(), Counter()
    failures, improved, regressed = [], [], []
    space_only = final_space_only = 0
    for key, row in rows.items():
        case, result = row["case"], row[mode]
        tests = checks(case, result)
        total.update(tests.keys())
        passed.update(tests)
        if tests.get("English exact") is False and not result["pending"] and not result["damaged"]:
            expected = case["prefix"] + result["expected"]
            actual = result["text"]
            if actual.replace(" ", "") == expected.replace(" ", ""):
                space_only += 1
                final_space_only += actual + " " == expected
        if not tests["exact"]:
            failures.append(failure(case, result, tests))
        if key in old:
            before = checks(case, old[key][mode])
            # Also catch a lost literal or damaged prefix in an already failing case.
            lost = [k for k, ok in before.items() if ok and not tests.get(k)]
            if lost:
                regressed.append(f"{key} ({', '.join(lost)})")
            if tests["exact"] and not before["exact"]:
                improved.append(key)
    print(f"\n{mode}")
    for label, n in total.items():
        hits = passed[label]
        if label in ERROR_RATES:
            label, hits = ERROR_RATES[label], n - hits
        print(f"  {label:25} {hits:3}/{n:<3} {hits/n:6.1%}")
    if total["English exact"]:
        print(f"  English space-only changes {space_only:2}/{total['English exact']} "
              f"({final_space_only} missing only the final Space)")
    skipped = sum(r["case"]["undo"] is not None for r in rows.values()) - total["exact undo"]
    if skipped:
        print(f"  Undo skipped after missed conversions: {skipped}")
    for line in failures:
        print(line)
    if old:
        print(f"  Improved ({len(improved)})", ", ".join(improved))
        print(f"  Regressions ({len(regressed)})", ", ".join(regressed))
    return bool(regressed if old else failures)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--baseline", type=Path)
    group.add_argument("--guards-only", action="store_true")
    args = parser.parse_args()
    try:
        backend, rows = load(args.report)
        print("Offline engine replay:", backend)
        old = check_baseline(backend, rows, args.baseline) if args.baseline else {}
        if old:
            print(f"Comparing {len(old)} shared cases, {len(rows)-len(old)} additions")
        if args.guards_only:
            for key, row in rows.items():
                if not row["case"]["guard"] and any(row[mode]["damaged"] for mode in MODES):
                    print(f"WARNING: {key} damaged existing text outside the guard subset")
            rows = {k: v for k, v in rows.items() if v["case"]["guard"]}
            if not rows:
                parser.error("No guard cases")
            print("Guard subset only")
        failures = [summarize(rows, old, mode) for mode in MODES]
        return int(any(failures))
    except (ValueError, OSError, KeyError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
