"""Validate the reviewed source manifest without credentials for the private host."""

import json
import re
import sys
import tomllib
from pathlib import Path


def validate(directory: Path, tier: str) -> None:
    with (directory / "manifest.toml").open("rb") as manifest:
        plugin = tomllib.load(manifest)
    descriptor = json.loads((directory / "tests" / "registry.json").read_text("utf-8"))
    sources = plugin.get("sources", [])
    supported = {"steam", "epic", "ea", "ubisoft", "custom_dir"}
    version = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
    if (
        plugin.get("id") != directory.name
        or not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", directory.name)
        or not version.fullmatch(plugin.get("version", ""))
        or plugin.get("trust_tier") != tier
        or plugin.get("kind") != "game_discovery"
        or plugin.get("host_version") != 2
        or plugin.get("permissions") != ["game_discovery_read"]
        or not sources
        or not set(sources) <= supported
        or len(set(sources)) != len(sources)
        or descriptor.get("platforms") != sources
        or not version.fullmatch(descriptor.get("min_app_version", ""))
        or any(not descriptor.get(key) for key in ("name", "author", "summary"))
    ):
        raise ValueError(f"Invalid plugin manifest or registry metadata in {directory}")


if __name__ == "__main__":
    validate(Path(sys.argv[1]), sys.argv[2])
