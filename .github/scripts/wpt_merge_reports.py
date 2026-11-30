#!/usr/bin/env python3
"""Merge the wptreport.json files written by each WPT shard into one report.

The merged report spans the earliest start to the latest end, keeps the first
shard's run_info and lists every result once, sorted by test.
"""

import argparse
import json
import sys


def merge(reports):
    if not reports:
        raise ValueError("no reports to merge")

    results = [result for report in reports for result in report["results"]]
    seen = set()
    for result in results:
        if result["test"] in seen:
            raise ValueError(f"{result['test']} appears in more than one shard")
        seen.add(result["test"])

    return {
        "time_start": min(report["time_start"] for report in reports),
        "time_end": max(report["time_end"] for report in reports),
        "run_info": reports[0]["run_info"],
        "results": sorted(results, key=lambda result: result["test"]),
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True)
    parser.add_argument("reports", nargs="+")
    args = parser.parse_args()

    reports = []
    for path in args.reports:
        with open(path, encoding="utf-8") as file:
            reports.append(json.load(file))

    try:
        merged = merge(reports)
    except ValueError as error:
        print(f"wpt_merge_reports: {error}", file=sys.stderr)
        return 1

    with open(args.output, "w", encoding="utf-8") as file:
        json.dump(merged, file, separators=(",", ":"))
    print(f"Merged {len(args.reports)} reports with {len(merged['results'])} results into {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
