"""Check the entire acceptance index at each wave and each 30-minute review."""
import csv
from collections import Counter
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
EXPECTED = {
    f"{family}-{i:02d}"
    for family, end in {
        "BOOT": 6, "ORCH": 7, "ARCH": 10, "NET": 10, "MIG": 12,
        "UI": 16, "F": 12, "SEC": 13, "PERF": 9, "REL": 10,
    }.items()
    for i in range(int(family != "PERF"), end + 1)
} | {f"G{i}" for i in range(8)}
STATES = {"НЕ НАЧАТО", "В РАБОТЕ", "РЕАЛИЗОВАНО", "ПРОВЕРЕНО",
          "ЗАБЛОКИРОВАНО", "ИСКЛЮЧЕНО С ОБОСНОВАНИЕМ"}
rows = list(csv.DictReader((ROOT / "SCOPE.tsv").open(encoding="utf-8"), delimiter="\t"))
ids = {row["ID"] for row in rows}
if len(rows) != len(ids) or ids != EXPECTED:
    sys.exit(f"Missing, duplicate or unknown IDs {EXPECTED ^ ids}")
for row in rows:
    if row["Status"] not in STATES or not row["Area"]:
        sys.exit(f"Missing status or area for {row['ID']}")
    if row["Status"] == "ПРОВЕРЕНО" and row["Stand"] in {"", "—"}:
        sys.exit(f"Missing evidence for {row['ID']}")
counts = Counter(row["Status"] for row in rows)
print(f"{counts['ПРОВЕРЕНО']}/{len(ids)} ({100*counts['ПРОВЕРЕНО']/len(ids):.2f}%)")
for status, count in sorted(counts.items()):
    print(f"{count} {status}  " + " ".join(r["ID"] for r in rows if r["Status"] == status))

# Additional catalogs overlap the top-level requirements. Never add the
# denominators together or treat a populated inventory as functional proof.
for name in ("PARITY_MATRIX.tsv", "MIGRATION_MATRIX.tsv"):
    with (ROOT / name).open(encoding="utf-8") as source:
        catalog = list(csv.DictReader(source, delimiter="\t"))
    if not catalog or len({r["id"] for r in catalog}) != len(catalog):
        sys.exit(f"{name} empty or duplicate entries")
    statistics = Counter(r["status"] for r in catalog)
    if statistics.keys() - STATES:
        sys.exit(f"Unknown states in {name}")
    print(f"{name} {statistics['ПРОВЕРЕНО']}/{len(catalog)} "
          f"({100*statistics['ПРОВЕРЕНО']/len(catalog):.2f}%)")
