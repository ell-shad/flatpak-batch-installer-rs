#!/usr/bin/env python3
"""Generate a CycloneDX 1.5 SBOM from Cargo.lock (no network needed)."""

from __future__ import annotations

import datetime as dt
import json
import pathlib
import re
import sys
import tomllib


def main() -> int:
    root = pathlib.Path(__file__).resolve().parents[2]
    out_path = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else root / "packaging" / "build" / "sbom.cdx.json"

    cargo_toml = (root / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "([^"]+)"', cargo_toml, flags=re.MULTILINE)
    if not match:
        print("error: could not read workspace version", file=sys.stderr)
        return 1
    version = match.group(1)

    with (root / "Cargo.lock").open("rb") as handle:
        lock = tomllib.load(handle)

    components = []
    for package in lock.get("package", []):
        name = package.get("name")
        pkg_version = package.get("version")
        if not name or not pkg_version:
            continue
        component = {
            "type": "library",
            "name": name,
            "version": pkg_version,
            "purl": f"pkg:cargo/{name}@{pkg_version}",
        }
        checksum = package.get("checksum")
        if checksum and len(checksum) == 64:
            component["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        components.append(component)

    bom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "timestamp": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "tools": {
                "components": [
                    {
                        "type": "application",
                        "name": "fbi-sbom-generator",
                        "version": "1",
                    }
                ]
            },
            "component": {
                "type": "application",
                "name": "flatpak-batch-installer",
                "version": version,
                "purl": f"pkg:cargo/flatpak-batch-installer@{version}",
            },
        },
        "components": sorted(components, key=lambda item: (item["name"], item["version"])),
    }
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(bom, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {out_path} with {len(components)} components")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
