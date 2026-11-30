#!/usr/bin/env python3
"""Tests for wpt_merge_reports.py. Run with `python3 -m unittest discover .github/scripts`."""

import unittest

from wpt_merge_reports import merge

RUN_INFO = {"product": "pageframe", "revision": "abc123"}


def report(time_start, time_end, *tests):
    return {
        "time_start": time_start,
        "time_end": time_end,
        "run_info": RUN_INFO,
        "results": [{"test": test, "status": "PASS", "subtests": []} for test in tests],
    }


class MergeTest(unittest.TestCase):
    def test_results_are_combined_and_sorted(self):
        merged = merge([report(20, 90, "/css/b.html", "/svg/a.svg"), report(10, 80, "/css/a.html")])
        self.assertEqual(
            [result["test"] for result in merged["results"]],
            ["/css/a.html", "/css/b.html", "/svg/a.svg"],
        )

    def test_times_span_every_shard(self):
        merged = merge([report(20, 90, "/css/b.html"), report(10, 80, "/css/a.html")])
        self.assertEqual((merged["time_start"], merged["time_end"]), (10, 90))
        self.assertEqual(merged["run_info"], RUN_INFO)

    def test_a_test_in_two_shards_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "/css/a.html"):
            merge([report(10, 20, "/css/a.html"), report(10, 20, "/css/a.html")])

    def test_no_reports_is_rejected(self):
        with self.assertRaises(ValueError):
            merge([])


if __name__ == "__main__":
    unittest.main()
