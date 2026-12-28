"""Checks README.md: every relative link and picture exists, and the pictures are small enough.

    python tools/readme/check_readme.py
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
LIMIT_EACH, LIMIT_ALL = 400 * 1024, 3 * 1024 * 1024


def main():
    text = (ROOT / "README.md").read_text(encoding="utf-8")
    targets = re.findall(r'\]\(([^)\s]+)\)', text) + re.findall(r'(?:src|srcset|href)="([^"]+)"', text)
    problems, weight = [], 0
    for target in sorted(set(targets)):
        if re.match(r'[a-z]+:', target):
            continue
        path = ROOT / target.split("#")[0]
        if not path.exists():
            problems.append(f"missing: {target}")
        elif path.suffix.lower() in (".png", ".jpg", ".jpeg", ".gif", ".webp"):
            size = path.stat().st_size
            weight += size
            if size > LIMIT_EACH:
                problems.append(f"too big ({size // 1024} KB): {target}")
    if weight > LIMIT_ALL:
        problems.append(f"pictures weigh {weight // 1024} KB in all")
    print(f"{len(set(targets))} links and pictures, pictures {weight // 1024} KB")
    for problem in problems:
        print("ERROR:", problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
