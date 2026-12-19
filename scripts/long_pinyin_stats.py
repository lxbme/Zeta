"""Compare the JSONL files from the long_pinyin Cargo example."""
import json
import math
import sys
from collections import Counter


def percentiles(us):
    samples = sorted(us)
    return [round(samples[math.ceil(p * len(samples)) - 1] / 1000, 2)
            for p in (0.5, 0.95, 0.99)] if samples else []


def summarize(rows):
    print('group       cases  L1  top5  found  final   calls  errors')
    for kind in dict.fromkeys([r['kind'] for r in rows] + ['errors_total']):
        group = [r for r in rows if (r['kind'] == kind if kind != 'errors_total'
                 else r['kind'] not in ('clean', 'control'))]
        print(f'{kind:12} {len(group):4} {sum(r["rank"] == 1 for r in group):3} '
              f'{sum((r["rank"] or 99) <= 5 for r in group):5} '
              f'{sum(bool(r["rank"]) for r in group):6} '
              f'{sum(r["top"] == r["want"] for r in group):6} '
              f'{sum(r["ai_us"] is not None for r in group):6} '
              f'{sum(bool(r["error"]) for r in group):6}')
    # Omitting h from a retroflex initial also counts as a fuzzy pronunciation.
    # Count identical keystrokes only once in the pooled accuracy comparison.
    unique = {}
    for r in rows:
        if r['kind'] not in ('clean', 'control'):
            unique.setdefault(r['keys'], r)
    hits = sum(r['top'] == r['want'] for r in unique.values())
    print('Distinct typo inputs:', hits, '/', len(unique),
          'L1:', sum(r['rank'] == 1 for r in unique.values()),
          'found:', sum(bool(r['rank']) for r in unique.values()))
    keys = [t for r in rows for t in r['us']]
    print(len(keys), 'keys, ms P50/P95/P99', percentiles(keys))
    print('Inference ms P50/P95/P99', percentiles([r['ai_us'] for r in rows if r['ai_us']]))


def main():
    first = None
    for path in sys.argv[1:]:
        with open(path, encoding='utf8') as source:
            rows = [json.loads(line) for line in source]
        ids = [(r['keys'], r['kind'], r['want']) for r in rows]
        if not rows or len(set(ids)) != len(rows):
            raise ValueError('Empty or duplicate cases')
        print(path)
        summarize(rows)
        if first is None:
            first, baseline = ids, rows
        else:
            if ids != first:
                raise ValueError('Replays do not match')
            for subset in ('clean', 'control', 'typos'):
                print(subset, Counter((a['top'] == a['want'], b['top'] == b['want'])
                      for a, b in zip(baseline, rows)
                      if (a['kind'] if a['kind'] in ('clean', 'control') else 'typos') == subset))


if __name__ == '__main__':
    main()
