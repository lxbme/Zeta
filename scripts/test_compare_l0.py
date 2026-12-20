import copy
import unittest

import compare_l0 as c


def fixture(learning="auto", timing=False):
    ident = dict(backend="native", learning=learning, mode="stream_replace",
                 worker="d"*64, assets="a"*64, digest="a"*64, version="1",
                 release=True, schema=None, deployment=None)
    header = dict(format=1, phase="manifest", requested="native", identity=ident,
                  cli="c"*64, learning=learning, mode="stream_replace", suite="e"*64,
                  seed=1, rounds=2 if timing else 0, warmup=1 if timing else 0,
                  shard=0, shards=1, startup_ns=1, elapsed_ns=1, unavailable=None, safety_failures=0)
    rows = []
    for n in range(4):
        token = f"{n:064x}"
        pair = dict(id=token, intent=token, family=token, group="name", variant="medial",
                    template=None, stage="cold", step=0, schedule="standard",
                    chars=n+1, keys=2, membership={}, listed=None)
        rows.append(dict(pair=pair, exposures=0, score=None, times=[], state=None, safety=None))
    manifest = dict(header, rows=rows)
    result = copy.deepcopy(manifest)
    result["phase"] = "timing" if timing else "quality"
    for i, r in enumerate(result["rows"]):
        t = dict(update_ns=[2, 3], boundary_ns=4+i, receipt_ns=1,
                 sequence_ns=10+i, menu_ns=[])
        r["times"] = [t.copy() for _ in range(2 if timing else 1)]
        r["state"] = dict(visible=0, immediate=0, saved=0, digest="f"*64, rows=0)
        if not timing:
            correct = i == 0
            r["score"] = dict(correct=correct, unconverted=False, partial_only=False,
                              corrected=False, safety=None, committed=True, preserved=False, receipts=1,
                              rank=1 if correct else None, page_size=1, target=None,
                              extra=0 if correct else None, selections=0, attempts=0, pages=0)
    return result, manifest


class PairedTests(unittest.TestCase):
    def setUp(self):
        self.new, self.nm = fixture("auto")
        self.old, self.om = fixture("off")

    def compare(self):
        return c.compare(self.new, self.old, self.nm, self.om, draws=100)

    def test_missing_even_when_both_truncated(self):
        self.new["rows"].pop()
        self.old["rows"].pop()
        with self.assertRaises(ValueError):
            self.compare()

    def test_wrong_backend(self):
        for report in [self.new, self.nm]:
            report["identity"]["backend"] = "mock"
        with self.assertRaises(ValueError):
            self.compare()

    def test_unequal_inputs_even_with_matching_local_plan(self):
        for report in [self.new, self.nm]:
            report["rows"][0]["pair"]["intent"] = "b"*64
        with self.assertRaises(ValueError):
            self.compare()

    def test_duplicate(self):
        self.new["rows"][1] = self.new["rows"][0]
        with self.assertRaises(ValueError):
            self.compare()

    def test_missing_timing(self):
        self.new["rows"][0]["times"] = []
        with self.assertRaises(ValueError):
            self.compare()

    def test_invalid_value(self):
        self.new["rows"][0]["times"][0]["boundary_ns"] = True
        with self.assertRaises(ValueError):
            self.compare()

    def test_direction(self):
        self.assertEqual(c.direction(0.1, 0.4, True), "better")
        self.assertEqual(c.direction(0.1, 0.4, False), "worse")
        self.assertEqual(c.direction(-0.1, 0.4, False), "hold")
        self.assertEqual(c.direction(0.0, 0.0, True), "hold")
        self.new["rows"][1]["score"].update(correct=True, rank=1, extra=0)
        report = self.compare()["groups"][0]
        self.assertEqual(report["metrics"]["top1"]["delta"], 0.25)
        self.assertEqual(report["metrics"]["top1"]["wins"], 1)
        self.assertIsNone(report["metrics"]["extra_per_100"]["interval"])

    def test_shards(self):
        shards = []
        for i in range(2):
            part = dict(self.new, shard=i, shards=2, rows=self.new["rows"][i::2])
            shards.append(part)
        merged = c.merge(shards[::-1], self.nm)
        self.assertEqual(merged["rows"], self.new["rows"])
        for invalid in [[shards[0]], [shards[1]]*2]:
            with self.assertRaises(ValueError):
                c.merge(invalid, self.nm)
        shards[0]["rows"] = shards[1]["rows"]
        with self.assertRaises(ValueError):
            c.merge(shards, self.nm)

    def test_family_not_repetition(self):
        a, m = fixture(timing=True)
        b, n = fixture("off", timing=True)
        for item in [a, b, m, n]:
            for row in item["rows"]:
                row["pair"]["family"] = "f"*64
        result = c.compare(a, b, m, n, draws=100)["groups"][0]
        self.assertEqual(result["families"], 1)
        metric = result["metrics"]["sequence_ns"]
        self.assertEqual(metric["candidate"]["count"], 8)
        self.assertEqual(metric["candidate"]["p95"], 13)
        self.assertEqual(metric["direction"], "hold")

    def test_incompatible_snapshot(self):
        self.new["rows"][0]["state"]["rows"] = 1
        with self.assertRaises(ValueError):
            self.compare()

    def test_missing_cost_is_not_zero(self):
        m = self.compare()["groups"][0]["metrics"]["extra_per_100"]
        self.assertIsNone(m["delta"])
        self.assertEqual(m["missing_candidate"], 3)
        self.assertEqual(m["candidate"]["known_denominator"], 1)

    def test_different_assets(self):
        for report in (self.new, self.nm):
            report["identity"].update(assets="f"*64, digest="f"*64)
        with self.assertRaises(ValueError):
            self.compare()

    def test_family_ratio_and_weighted_p95(self):
        labels = ["a", "a", "b", "b", "c"]
        values = [[1, 2, 3], [4, 5], [100], [99]*10, [50]*23]
        draws = c.Draws(labels, 123, 42)
        quantiles = draws.p95(values)
        ratios = draws.ratio([1, 2, 3, 4, 5], [1, 4, 9, 16, 25], 100.)
        for i, weights in enumerate(draws.weights):
            sample = [j for j, owner in enumerate(draws.owners) for _ in range(weights[owner])]
            expected = sorted(v for j in sample for v in values[j])
            self.assertEqual(quantiles[i], c.quantile(expected, 95))
            self.assertAlmostEqual(ratios[i], 100*sum(j+1 for j in sample)
                                   / sum((j+1)**2 for j in sample))

    def test_acceptance_order_is_part_of_training_history(self):
        # Same number of accepted presentations at step two, opposite successes.
        for report, plan, successes in [(self.new,self.nm,[False,True]),
                                          (self.old,self.om,[True,False])]:
            for doc in (report,plan):
                for i, row in enumerate(doc["rows"]):
                    row["pair"].update(family="a"*64, stage=["cold","teach","teach","restart"][i],
                                       step=[0,1,2,2][i])
                    if i==3:
                        row["pair"]["id"]=doc["rows"][0]["pair"]["id"]
            for i, success in enumerate(successes,1):
                row=report["rows"][i]
                row["exposures"]=sum(successes[:i-1])
                row["score"].update(correct=success, receipts=int(success))
                row["times"][0].update(receipt_ns=int(success), sequence_ns=9+i+int(success))
            report["rows"][-1]["exposures"]=1
        result=self.compare()
        self.assertEqual(sum(s["count"] for s in result["groups"]),4)
        self.assertFalse(result["equal_training"])
        restarted=next(s for s in result["groups"] if s["stage"]=="restart")
        self.assertEqual(restarted["unequal_histories"],1)
        self.assertEqual(restarted["comparison"],"intended_treatment")

    def test_protected_loss_preserved_and_counted(self):
        for doc in (self.new, self.old, self.nm, self.om):
            doc["rows"][0]["pair"].update(group="protected", variant="version")
        row = self.new["rows"][0]
        row.update(safety="protected_mismatch")
        row["score"].update(correct=False, rank=None, safety="protected_mismatch")
        with self.assertRaises(ValueError):
            self.compare()
        self.new["safety_failures"] = 1
        result = self.compare()
        self.assertEqual(result["safety_failures"], [1, 0])
        self.assertEqual(result["groups"][0]["safety_failures"], [1, 0])

    def test_duplicate_role_rejected(self):
        for report in [self.new, self.old, self.nm, self.om]:
            report["rows"][0]["pair"]["variant"] = "password"
        with self.assertRaises(ValueError):
            self.compare()
