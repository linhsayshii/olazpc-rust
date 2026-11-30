#!/usr/bin/env python3
"""Checks that a `swift test` log really ran to the end (gate check 5).

`swift test` can exit 0 on a run that stopped early: the swift-testing helper vanished partway through and no summary
was printed (seen on 2026-11-30 on `main` 4ec4d10 and on `feat/legacy-removal`, parallel runs only). A passing exit
code is therefore not enough. This script fails unless both summaries are there and passed:

  XCTest:        Test Suite 'All tests' | 'Selected tests' passed ...   followed by   Executed N tests, with 0 failures
  swift-testing: Test run with N tests in M suites passed ...

and each N is at least its floor (the counts of the last full run; lower a floor on purpose when tests are deleted).

Usage: check-test-summary.py LOG --min-swift-testing N --min-xctest N
       check-test-summary.py --self-test
"""
import argparse
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
XCTEST_SUITE = re.compile(r"Test Suite '(All tests|Selected tests)' (passed|failed) at")
XCTEST_EXECUTED = re.compile(r"Executed (\d+) tests?, with (\d+) failures?")
SWIFT_TESTING = re.compile(r"Test run with (\d+) tests? in (\d+) suites? (passed|failed)")


def check(text: str, min_swift_testing: int, min_xctest: int) -> tuple[bool, str]:
    """Returns (ok, reason). `reason` names what is missing or short."""
    lines = [ANSI.sub("", line) for line in text.splitlines()]

    xctest_total = None
    for i, line in enumerate(lines):
        m = XCTEST_SUITE.search(line)
        if not m:
            continue
        if m.group(2) != "passed":
            return False, f"XCTest summary says '{m.group(1)}' failed"
        for follow in lines[i + 1 : i + 4]:
            e = XCTEST_EXECUTED.search(follow)
            if e:
                if int(e.group(2)) != 0:
                    return False, f"XCTest summary reports {e.group(2)} failures"
                xctest_total = int(e.group(1))
                break
    if min_xctest > 0 and xctest_total is None:
        return False, "no XCTest summary ('Test Suite ... passed' + 'Executed N tests'): the XCTest run did not finish"
    if xctest_total is not None and xctest_total < min_xctest:
        return False, f"XCTest ran {xctest_total} tests, below the floor of {min_xctest}"

    runs = [SWIFT_TESTING.search(line) for line in lines]
    runs = [m for m in runs if m]
    if not runs:
        return False, (
            "no swift-testing summary ('Test run with N tests in M suites passed'): "
            "the run stopped before it finished, even though swift test exited 0"
        )
    last = runs[-1]
    if last.group(3) != "passed":
        return False, "swift-testing summary says the run failed"
    total = int(last.group(1))
    if total < min_swift_testing:
        return False, f"swift-testing ran {total} tests, below the floor of {min_swift_testing}"
    return True, f"XCTest {xctest_total if xctest_total is not None else '-'} tests, swift-testing {total} tests"


SAMPLE_XCTEST = """Test Suite 'Selected tests' started at 2026-11-30 17:31:48.610.
Test Suite 'Selected tests' passed at 2026-11-30 17:53:53.645.
\t Executed 19 tests, with 0 failures (0 unexpected) in 1325.028 (1325.032) seconds
"""
SAMPLE_SWIFT_OK = "\x1b[1;32m✔\x1b[0m Test run with 607 tests in 103 suites passed after 192.966 seconds.\n"
SAMPLE_TRUNCATED = "◇ Test planOpenComputesGrowthAndCappedMinWidth() started.\n"


def self_test() -> int:
    cases = [
        ("complete run", SAMPLE_XCTEST + SAMPLE_SWIFT_OK, True),
        ("swift-testing truncated (helper vanished, exit 0)", SAMPLE_XCTEST + SAMPLE_TRUNCATED, False),
        ("XCTest summary missing", SAMPLE_SWIFT_OK, False),
        ("below the swift-testing floor", SAMPLE_XCTEST + SAMPLE_SWIFT_OK.replace("607", "580"), False),
        ("below the XCTest floor", SAMPLE_XCTEST.replace("19 tests", "12 tests") + SAMPLE_SWIFT_OK, False),
        ("swift-testing failed", SAMPLE_XCTEST + SAMPLE_SWIFT_OK.replace("passed after", "failed after"), False),
        ("XCTest failed", SAMPLE_XCTEST.replace("' passed at", "' failed at") + SAMPLE_SWIFT_OK, False),
    ]
    bad = 0
    for name, text, want in cases:
        ok, reason = check(text, min_swift_testing=600, min_xctest=19)
        mark = "ok " if ok == want else "BAD"
        bad += ok != want
        print(f"{mark} {name}: {'pass' if ok else 'fail'} ({reason})")
    return 1 if bad else 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("log", nargs="?")
    ap.add_argument("--min-swift-testing", type=int, default=0)
    ap.add_argument("--min-xctest", type=int, default=0)
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args()
    if args.self_test:
        return self_test()
    if not args.log:
        ap.error("LOG is required")
    with open(args.log, encoding="utf-8", errors="replace") as f:
        ok, reason = check(f.read(), args.min_swift_testing, args.min_xctest)
    print(("summary OK: " if ok else "summary FAIL: ") + reason)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
