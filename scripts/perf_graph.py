#!/usr/bin/env python3
"""Copy the demo into a new directory and pad it with inactive states."""

import argparse
import json
from pathlib import Path
import shutil


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("nodes", type=int, choices=(64, 128, 129, 512, 4096))
    parser.add_argument("output", type=Path, help="new directory for the padded assets")
    args = parser.parse_args()

    demo = Path(__file__).resolve().parents[1] / "assets" / "demo"
    output = args.output.resolve()
    if output.is_relative_to(demo) or output.exists():
        parser.error("output must be a new directory outside the demo assets")

    manifest = json.loads((demo / "manifest.json").read_text(encoding="utf-8"))
    existing = sum(
        len(json.loads((demo / path).read_text(encoding="utf-8")).get("states", []))
        for path in manifest["state_files"]
    )
    if args.nodes <= existing:
        parser.error(f"nodes must exceed the demo's {existing} states")

    # Keep the original three active regions, transitions and permissions.
    # These siblings of Run receive no grants and have no incoming transitions.
    padding = {
        "states": [
            {
                "id": f"actor.movement.perf_pad_{i:04d}",
                "parent": "actor.movement",
                "kind": "atomic",
            }
            for i in range(args.nodes - existing)
        ]
    }
    shutil.copytree(demo, output)
    fragment = "states/perf_padding.json"
    (output / fragment).write_text(json.dumps(padding) + "\n", encoding="utf-8")
    manifest["state_files"].append(fragment)
    manifest_path = output / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(manifest_path)


if __name__ == "__main__":
    main()
