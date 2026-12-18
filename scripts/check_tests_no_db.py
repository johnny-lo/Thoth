#!/usr/bin/env python3
"""tests-no-db check: tests must not open the database (TESTS-1).

Scans every ``.rs`` file under ``tests/`` for lines that mention rusqlite,
``Connection::open``, ``state.db``, ``global.db``, ``state_conn`` or
``global_conn`` (the last two are the Fixture methods that return a
connection; counted since TESTGAP-2), and compares the count per
file with ``scripts/tests_db_allowlist.txt``. The allowlist records what is
allowed *today*; a file not in it must have no such line, a listed file may
not grow, and a listed file that shrank must have its number lowered. The
script only reads: it never edits a file, never touches git, never uses the
network, and needs only the standard library.

    python scripts/check_tests_no_db.py                 # exit 0: ok / 1: FAIL
    python scripts/check_tests_no_db.py --print-counts  # the current counts,
                                                        # in allowlist format

Counting rule (one hit per line at most): strip the line; a line starting
with ``//`` is a comment and never counts; otherwise it counts when it contains
any of the tokens as a plain, case-sensitive substring. A path string that
mentions ``state.db`` or an assertion that quotes one of the tokens counts too:
the rule is about the text, not about whether a connection is really opened.

A scan that cannot finish is never green: a directory under ``tests/`` that
cannot be listed, a file that cannot be read or is not UTF-8, or a missing
``tests/`` directory is exit 1 with the path and the reason (also under
``--print-counts``).

Allowlist lines are ``path count``. The path is normalised before it is
stored, compared with the scan or checked for duplicates (``\\`` to ``/``,
``.`` segments and doubled slashes dropped), so ``tests/common/./mod.rs`` is
``tests/common/mod.rs``; the count is ASCII digits only. A bad line is exit 1
with the allowlist path, the line number and the reason.
"""
import argparse
import os
import re
import sys
from pathlib import Path, PurePosixPath

TOKENS = ("rusqlite", "Connection::open", "state.db", "global.db", "state_conn", "global_conn")
DEFAULT_ALLOWLIST = "scripts/tests_db_allowlist.txt"
TESTS_DIR = "tests"
MAX_LINES_SHOWN = 5
ASCII_COUNT = re.compile(r"[0-9]+")


class CheckError(Exception):
    pass


def rel_posix(path, root):
    return path.relative_to(root).as_posix()


def count_hits(text):
    hits = []
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if stripped.startswith("//"):
            continue
        if any(token in stripped for token in TOKENS):
            hits.append((number, stripped))
    return len(hits), hits


def rs_files(root):
    tests = root / TESTS_DIR

    def cannot_list(error):
        where = getattr(error, "filename", None) or str(tests)
        try:
            shown = rel_posix(Path(where), root)
        except ValueError:
            shown = str(where)
        raise CheckError(f"cannot list {shown}: {error}") from error

    files = []
    for dirpath, dirnames, filenames in os.walk(tests, onerror=cannot_list):
        dirnames.sort()
        for name in filenames:
            if not name.endswith(".rs"):
                continue
            path = Path(dirpath) / name
            if path.is_file():
                files.append(path)
    return sorted(files, key=lambda p: rel_posix(p, root))


def scan(root):
    tests = root / TESTS_DIR
    if not tests.is_dir():
        raise CheckError(f"no {TESTS_DIR}/ directory under {root}")
    found = {}
    for path in rs_files(root):
        try:
            data = path.read_bytes()
        except OSError as e:
            raise CheckError(f"cannot read {rel_posix(path, root)}: {e}") from e
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError as e:
            raise CheckError(f"cannot decode {rel_posix(path, root)} as UTF-8: {e}") from e
        found[rel_posix(path, root)] = count_hits(text)
    return found


def listed_path_key(rel, where):
    slashed = rel.replace("\\", "/")
    pure = PurePosixPath(slashed)
    if pure.is_absolute() or (len(slashed) > 1 and slashed[1] == ":"):
        raise CheckError(f"{where}: {rel} is an absolute path; use a path relative to the repo root")
    if ".." in pure.parts or pure.parts[:1] != (TESTS_DIR,) or len(pure.parts) < 2:
        raise CheckError(f"{where}: {rel} is not a path under {TESTS_DIR}/")
    return pure.as_posix()


def listed_count(count_text, rel, where):
    if not ASCII_COUNT.fullmatch(count_text):
        raise CheckError(
            f"{where}: count for {rel} must be a non-negative integer (ASCII digits only), got {count_text!r}"
        )
    try:
        return int(count_text)
    except ValueError as e:
        raise CheckError(
            f"{where}: count for {rel} must be a non-negative integer, got {count_text!r}: {e}"
        ) from None


def parse_allowlist(path):
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        raise CheckError(
            f"allowlist {path} does not exist; create it from `--print-counts`"
        ) from None
    except OSError as e:
        raise CheckError(f"cannot read allowlist {path}: {e}") from e
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as e:
        raise CheckError(f"cannot decode allowlist {path} as UTF-8: {e}") from e
    allowed = {}
    for number, raw in enumerate(text.splitlines(), start=1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 2:
            raise CheckError(
                f"{path}:{number}: expected `path count`, got {line!r}"
            )
        rel, count_text = parts
        where = f"{path}:{number}"
        count = listed_count(count_text, rel, where)
        key = listed_path_key(rel, where)
        if key in allowed:
            spelled = "" if key == rel else f" (written as {rel} here)"
            raise CheckError(f"{where}: {key} is listed more than once{spelled}")
        allowed[key] = count
    return allowed


def print_counts(found, out):
    for rel in sorted(found):
        count, _ = found[rel]
        if count > 0:
            out.write(f"{rel} {count}\n")


def judge(found, allowed, out):
    failures = 0
    for rel in sorted(set(found) | set(allowed)):
        actual = found[rel][0] if rel in found else None
        hits = found[rel][1] if rel in found else []
        wanted = allowed.get(rel)
        if rel not in found:
            out.write(f"{rel}: listed in the allowlist with {wanted} line(s) but the file does not exist; remove the entry\n")
            failures += 1
        elif wanted is None:
            if actual > 0:
                out.write(f"{rel}: {actual} line(s) open or name the database, allowed 0 (not in the allowlist)\n")
                for number, text in hits[:MAX_LINES_SHOWN]:
                    out.write(f"  {rel}:{number}: {text}\n")
                failures += 1
        elif actual > wanted:
            out.write(f"{rel}: {actual} line(s), allowed {wanted}: more than the allowlist permits\n")
            for number, text in hits[:MAX_LINES_SHOWN]:
                out.write(f"  {rel}:{number}: {text}\n")
            failures += 1
        elif actual < wanted:
            out.write(f"{rel}: {actual} line(s), allowed {wanted}: fewer than listed; lower the number in the allowlist to {actual} (it only goes down)\n")
            failures += 1
    if failures:
        out.write(f"FAIL: {failures} file(s)\n")
        return 1
    scanned = len(found)
    permitted = sum(allowed.values())
    out.write(f"ok: scanned {scanned} file(s) under {TESTS_DIR}/, {permitted} database line(s) allowed in {len(allowed)} file(s)\n")
    return 0


def main(argv=None):
    streams = (
        (sys.stdin, {}),
        (sys.stdout, {"newline": "\n"}),
        (sys.stderr, {"newline": "\n"}),
    )
    for stream, extra in streams:
        try:
            stream.reconfigure(encoding="utf-8", errors="replace", **extra)
        except (AttributeError, ValueError):
            pass
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--root",
        default=None,
        help="repository root (default: the parent of the scripts/ directory)",
    )
    parser.add_argument(
        "--allowlist",
        default=DEFAULT_ALLOWLIST,
        help=f"allowlist file (default: {DEFAULT_ALLOWLIST}; a relative path is taken from --root)",
    )
    parser.add_argument(
        "--print-counts",
        action="store_true",
        help="print the current counts in allowlist format and exit 0; the allowlist is not read",
    )
    args = parser.parse_args(argv)
    root = Path(args.root) if args.root else Path(__file__).resolve().parent.parent
    root = root.resolve()
    allowlist = Path(args.allowlist)
    if not allowlist.is_absolute():
        allowlist = root / allowlist
    try:
        found = scan(root)
        if args.print_counts:
            print_counts(found, sys.stdout)
            return 0
        allowed = parse_allowlist(allowlist)
    except CheckError as e:
        sys.stderr.write(f"error: {e}\n")
        return 1
    return judge(found, allowed, sys.stdout)


if __name__ == "__main__":
    sys.exit(main())
