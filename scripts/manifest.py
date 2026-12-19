#!/usr/bin/env python3
"""Generates Schema 3 kind="runtime" manifest.json from gizlet.toml.

Uses Python 3.9+ standard library only (with a lightweight fallback TOML parser
when tomllib from Python 3.11+ is unavailable).
"""

import json
from pathlib import Path, PurePosixPath
import re
import shutil
import sys
from typing import Any, Dict, List, Tuple

try:
    import tomllib  # type: ignore[import-not-found]
except ImportError:
    tomllib = None  # type: ignore[assignment]

FORBIDDEN_APP_FIELDS = (
    "category",
    "platform",
    "subcategories",
    "assets",
    "runner",
    "payload",
)

SEMVER_PREFIX_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[.-][0-9A-Za-z.-]+)?$")
REVERSE_DNS_RE = re.compile(r"^[a-z0-9][a-z0-9_-]*(?:\.[a-z0-9][a-z0-9_-]*)+$")


def _strip_toml_comment(line: str) -> str:
    in_double = False
    in_single = False
    escaped = False
    for idx, ch in enumerate(line):
        if in_double:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        elif in_single:
            if ch == "'":
                in_single = False
        else:
            if ch == '"':
                in_double = True
            elif ch == "'":
                in_single = True
            elif ch == "#":
                return line[:idx]
    return line


def _split_top_level(text: str, sep: str) -> List[str]:
    parts: List[str] = []
    buf: List[str] = []
    in_double = False
    in_single = False
    escaped = False
    depth = 0
    for ch in text:
        if in_double:
            buf.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        elif in_single:
            buf.append(ch)
            if ch == "'":
                in_single = False
        else:
            if ch == '"':
                in_double = True
                buf.append(ch)
            elif ch == "'":
                in_single = True
                buf.append(ch)
            elif ch == "[":
                depth += 1
                buf.append(ch)
            elif ch == "]":
                depth -= 1
                buf.append(ch)
            elif ch == sep and depth == 0:
                parts.append("".join(buf))
                buf = []
            else:
                buf.append(ch)
    parts.append("".join(buf))
    return parts


def _parse_toml_value(raw: str) -> Any:
    val = raw.strip()
    if not val:
        raise ValueError("empty TOML value")
    if val.startswith('"') and val.endswith('"'):
        return json.loads(val)
    if val.startswith("'") and val.endswith("'"):
        return val[1:-1]
    if val == "true":
        return True
    if val == "false":
        return False
    if val.startswith("[") and val.endswith("]"):
        inner = val[1:-1].strip()
        if not inner:
            return []
        items = []
        for item in _split_top_level(inner, ","):
            if item.strip():
                items.append(_parse_toml_value(item))
        return items
    if re.fullmatch(r"[+-]?[0-9][0-9_]*", val):
        return int(val.replace("_", ""))
    raise ValueError(f"unsupported TOML value: {val!r}")


def _parse_toml_key(raw: str) -> str:
    key = raw.strip()
    if (key.startswith('"') and key.endswith('"')) or (key.startswith("'") and key.endswith("'")):
        return str(_parse_toml_value(key))
    if not re.fullmatch(r"[A-Za-z0-9_-]+", key):
        raise ValueError(f"invalid TOML key: {key!r}")
    return key


def parse_toml_fallback(text: str) -> Dict[str, Any]:
    """Minimal pure-stdlib TOML parser for gizlet.toml (Python 3.9/3.10 fallback)."""
    root: Dict[str, Any] = {}
    current: Dict[str, Any] = root
    lines = text.splitlines()
    idx = 0
    while idx < len(lines):
        line = _strip_toml_comment(lines[idx]).strip()
        idx += 1
        if not line:
            continue
        if line.startswith("[[") and line.endswith("]]"):
            name = _parse_toml_key(line[2:-2])
            arr = root.setdefault(name, [])
            if not isinstance(arr, list):
                raise ValueError(f"TOML key {name!r} is not an array of tables")
            table: Dict[str, Any] = {}
            arr.append(table)
            current = table
            continue
        if line.startswith("[") and line.endswith("]"):
            name = _parse_toml_key(line[1:-1])
            table = root.setdefault(name, {})
            if not isinstance(table, dict):
                raise ValueError(f"TOML key {name!r} is not a table")
            current = table
            continue
        eq = line.find("=")
        if eq <= 0:
            raise ValueError(f"invalid TOML assignment: {line!r}")
        key = _parse_toml_key(line[:eq])
        val_str = line[eq + 1 :].strip()
        # Handle multi-line arrays cleanly.
        while val_str.startswith("[") and not val_str.endswith("]") and idx < len(lines):
            next_part = _strip_toml_comment(lines[idx]).strip()
            idx += 1
            if next_part:
                val_str = f"{val_str} {next_part}"
        current[key] = _parse_toml_value(val_str)
    return root


def load_toml(text: str) -> Dict[str, Any]:
    if tomllib is not None:
        return tomllib.loads(text)
    return parse_toml_fallback(text)


def _validate_rel_posix(field: str, value: str, source: Path) -> str:
    if not isinstance(value, str) or not value or "\\" in value or "\0" in value:
        raise ValueError(f"{source}: {field} must be a non-empty relative POSIX path")
    p = PurePosixPath(value)
    if p.is_absolute() or ".." in p.parts or "." in p.parts or str(p) == ".":
        raise ValueError(f"{source}: {field} ({value!r}) must be a relative path inside the package")
    return str(p)


def build_manifest(gizlet: Dict[str, Any], source: Path) -> Tuple[Dict[str, Any], List[Tuple[Path, str]]]:
    """Validates gizlet.toml dict and builds Schema 3 kind='runtime' manifest dict."""
    kind = gizlet.get("kind", "app")
    if kind != "runtime":
        raise ValueError(f"{source}: expected kind = 'runtime', found {kind!r}")

    packages = gizlet.get("packages", [])
    if not isinstance(packages, list) or len(packages) != 1 or not isinstance(packages[0], dict):
        raise ValueError(f"{source}: expected exactly one [[packages]] entry, found {len(packages) if isinstance(packages, list) else 'invalid'}")
    pkg = packages[0]

    for forbidden in FORBIDDEN_APP_FIELDS:
        if forbidden in gizlet or forbidden in pkg:
            raise ValueError(f"{source}: runtime package must not declare app-only field {forbidden!r}")

    for req in ("id", "name", "version"):
        if not isinstance(gizlet.get(req), str) or not gizlet[req].strip():
            raise ValueError(f"{source}: missing required string field {req!r}")
    if not REVERSE_DNS_RE.fullmatch(gizlet["id"]):
        raise ValueError(f"{source}: invalid reverse-DNS id {gizlet['id']!r}")
    if not SEMVER_PREFIX_RE.fullmatch(gizlet["version"]):
        raise ValueError(f"{source}: invalid version {gizlet['version']!r}")

    manifest: Dict[str, Any] = {
        "schema": 3,
        "kind": "runtime",
    }
    for key in ("id", "name", "names", "version", "description", "descriptions", "color"):
        if key in gizlet:
            manifest[key] = gizlet[key]

    runtime_ver = gizlet.get("runtime", 1)
    if runtime_ver != 1:
        raise ValueError(f"{source}: unsupported runtime version {runtime_ver!r} (expected 1)")
    manifest["runtime"] = runtime_ver

    for key in ("target", "tier"):
        if not isinstance(pkg.get(key), str) or not pkg[key].strip():
            raise ValueError(f"{source}: [[packages]] missing {key!r}")
        manifest[key] = pkg[key]
    if manifest["tier"] not in ("lite", "full"):
        raise ValueError(f"{source}: invalid tier {manifest['tier']!r}")

    if "entry" in pkg:
        manifest["entry"] = _validate_rel_posix("entry", pkg["entry"], source)

    if "rootfs" not in pkg:
        raise ValueError(f"{source}: [[packages]] missing 'rootfs'")
    manifest["rootfs"] = _validate_rel_posix("rootfs", pkg["rootfs"], source)

    for key in ("runtimes", "mount_names"):
        if key in pkg:
            manifest[key] = list(pkg[key])

    extra_copies: List[Tuple[Path, str]] = []
    if "icon" in gizlet:
        icon = source.parent / gizlet["icon"]
        manifest["icon"] = f"icon{icon.suffix}"
        extra_copies.append((icon, manifest["icon"]))

    # Final defensive guard: zero forbidden app-only fields in emitted manifest.json.
    for forbidden in FORBIDDEN_APP_FIELDS:
        if forbidden in manifest:
            raise ValueError(f"{source}: emitted manifest contains forbidden field {forbidden!r}")

    return manifest, extra_copies


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(f"usage: {sys.argv[0]} GIZLET_TOML OUTPUT_MANIFEST")

    source, output = (Path(arg) for arg in sys.argv[1:])
    try:
        gizlet = load_toml(source.read_text(encoding="utf-8"))
        manifest, extra_copies = build_manifest(gizlet, source)
    except Exception as exc:
        sys.exit(str(exc))

    output.parent.mkdir(parents=True, exist_ok=True)
    for src_file, rel_dest in extra_copies:
        shutil.copyfile(src_file, output.parent / rel_dest)
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
