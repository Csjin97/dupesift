"""합성 코퍼스 평가 결과 요약. 사용: python scripts/eval_summary.py [--run data/eval/run] [--tables]

보고서(report.txt, UTF-8 BOM), 매칭 단계 시간 합, DB 크기, posting 계열 표의 행 수를 출력한다.
--tables는 DB 사본에서 표를 하나씩 지우고 VACUUM해 표별 크기 기여를 잰다(원본은 건드리지 않는다).
"""
import argparse
from contextlib import closing
import os
import re
import shutil
import sqlite3
import tempfile


def report(run):
    path = os.path.join(run, "report.txt")
    if os.path.exists(path):
        with open(path, encoding="utf-8-sig") as stream:
            print(stream.read().rstrip())
    else:
        print(f"(보고서 없음: {path})")


def timings(run):
    path = os.path.join(run, "server.out.log")
    if not os.path.exists(path):
        return
    total = {}
    fields = re.compile(r"\b(whole_ms|partial_ms|ranking_ms)=(\d+)")
    with open(path, encoding="utf-8", errors="replace") as stream:
        for line in stream:
            if "\x1b[" in line:
                line = re.sub(r"\x1b\[[0-9;]*m", "", line)
            if "whole_ms=" not in line and "ranking_ms=" not in line and "partial_ms=" not in line:
                continue
            for key, value in fields.findall(line):
                total[key] = total.get(key, 0) + int(value)
    if total:
        print("매칭 단계 시간 합(ms): " + ", ".join(f"{k}={v}" for k, v in sorted(total.items())))


def db_stats(db):
    with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as conn:
        pages, size = conn.execute("pragma page_count").fetchone()[0], conn.execute("pragma page_size").fetchone()[0]
        files = conn.execute("select count(*) from files where deleted_at is null").fetchone()[0]
        print(f"DB {pages * size / 1024 / 1024:.1f}MB (page {size}), active files {files}")
        for (name,) in conn.execute("select name from sqlite_master where type='table' and name like '%posting%' order by name"):
            rows = conn.execute(f'select count(*) from "{name}"').fetchone()[0]
            print(f"  {name}: {rows} rows")


def table_sizes(db):
    # Full DB copies go next to the evaluated DB (work drive), not the C: temp folder.
    with tempfile.TemporaryDirectory(prefix="table-sizes-", dir=os.path.dirname(os.path.abspath(db))) as tmp:
        _measure_tables(db, tmp)


def _measure_tables(db, tmp):
    base = os.path.join(tmp, "base.db")
    with closing(sqlite3.connect(base)) as dst:
        with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as src:
            src.backup(dst)
        dst.execute("VACUUM")
        objs = dst.execute(
            "select type, name from sqlite_master where type in ('table','index') and name not like 'sqlite_%'"
        ).fetchall()
    total = os.path.getsize(base)
    results = []
    for kind, name in objs:
        copy = os.path.join(tmp, "x.db")
        shutil.copy(base, copy)
        conn = sqlite3.connect(copy)
        try:
            conn.execute("PRAGMA foreign_keys=OFF")
            if kind == "table":
                for (obj_kind, obj) in conn.execute(
                    "select type, name from sqlite_master where type in ('trigger','view')"
                ).fetchall():
                    # view를 지우면 그 view의 INSTEAD OF trigger도 함께 사라진다. 목록은 미리 읽었으므로
                    # 이미 없어진 trigger를 다시 지우다 실패해 모든 표가 0으로 기록되지 않게 한다.
                    conn.execute(f'DROP {obj_kind.upper()} IF EXISTS "{obj}"')
                conn.execute(f'DROP TABLE "{name}"')
            else:
                conn.execute(f'DROP INDEX "{name}"')
            conn.commit()
            conn.execute("VACUUM")
            results.append((total - os.path.getsize(copy), kind, name))
        except sqlite3.Error as error:
            results.append((0, kind, f"{name} (측정 실패: {error})"))
        finally:
            conn.close()
    print(f"표별 크기 기여(VACUUM 뒤 {total / 1024 / 1024:.1f}MB 기준, 표는 자기 색인 포함):")
    for size, kind, name in sorted(results, reverse=True)[:15]:
        print(f"  {size / 1024:8.0f} KB {size * 100 / total:5.1f}%  {kind:5} {name}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--run", default="data/eval/run")
    parser.add_argument("--tables", action="store_true")
    args = parser.parse_args()
    report(args.run)
    timings(args.run)
    db = os.path.join(args.run, "dupesift.db")
    if os.path.exists(db):
        db_stats(db)
        if args.tables:
            table_sizes(db)


if __name__ == "__main__":
    main()
