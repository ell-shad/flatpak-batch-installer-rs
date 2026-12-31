#!/usr/bin/env python3
"""Generate a CycloneDX 1.5 SBOM from Cargo.lock (no network needed).

Only runtime and build dependencies reachable from workspace crates are
included. Dev-only dependencies are excluded (REVIEW-ROADMAP S4).
"""

from __future__ import annotations

import datetime as dt
import json
import pathlib
import re
import sys
import tomllib


def _dep_name(spec: str) -> str:
    """First token of a Cargo.lock dependency entry (name or name version)."""
    parts = spec.split()
    return parts[0] if parts else spec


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
    packages = lock.get("package", [])

    # Normal and build dependencies of each workspace member (not dev-deps).
    root_names: set[str] = set()
    for member in ("fbi-core", "fbi-flatpak", "fbi-gui", "fbi-test-support"):
        manifest = root / "crates" / member / "Cargo.toml"
        if not manifest.is_file():
            continue
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        root_names.add(data.get("package", {}).get("name", member))
        for section in ("dependencies", "build-dependencies"):
            for key, value in data.get(section, {}).items():
                if isinstance(value, dict) and value.get("package"):
                    root_names.add(value["package"])
                else:
                    root_names.add(key)

    by_name: dict[str, list[dict]] = {}
    for package in packages:
        name = package.get("name")
        if name:
            by_name.setdefault(name, []).append(package)

    reachable: set[tuple[str, str]] = set()
    queue: list[str] = list(root_names)
    seen_names: set[str] = set()
    while queue:
        name = queue.pop()
        if name in seen_names:
            continue
        seen_names.add(name)
        for package in by_name.get(name, []):
            pkg_version = package.get("version", "")
            key = (name, pkg_version)
            if key in reachable:
                continue
            reachable.add(key)
            for dep in package.get("dependencies", []):
                queue.append(_dep_name(dep))

    components = []
    for package in packages:
        name = package.get("name")
        pkg_version = package.get("version")
        if not name or not pkg_version:
            continue
        if (name, pkg_version) not in reachable:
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
                        "version": "2",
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
