"""Archive exactly the shipped Duck Image files, excluding local settings/media."""
from __future__ import annotations

import argparse
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from package_installer import DIST_FILES


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    for relative in DIST_FILES:
        if not (args.source / relative).is_file():
            parser.error(f"Missing packaged file: {relative}")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(args.output, "w", compression=ZIP_DEFLATED, compresslevel=6) as archive:
        for relative in DIST_FILES:
            archive.write(args.source / relative, relative)
    print(f"Wrote {args.output} ({len(DIST_FILES)} files)")


if __name__ == "__main__":
    main()
