#!/usr/bin/env python3
"""Packages OpenBryo ARM64 runtime into a deterministic Gizlet OS Schema 3 .gzl archive.

Stages:
- SquashFS root (runtime.sqfs): bin/openbryo (0755), usr/share/doc/openbryo/copyright (0644)
- Outer ZIP32 (.gzl): manifest.json, bin/launch (0755), runtime.sqfs (0644),
  LICENSE, NOTICE.md, CHECKSUMS

Python 3.9+ standard library only (zero pip dependencies).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
from typing import Any, Dict, Optional
import zipfile

SCRIPTS_DIR = Path(__file__).resolve().parent
PROJECT_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

from manifest import FORBIDDEN_APP_FIELDS, build_manifest, load_toml  # noqa: E402

PT_INTERP = 3


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def verify_aarch64_elf_bytes(data: bytes, label: str, require_static: bool = False) -> None:
    if len(data) < 64 or data[:4] != b"\x7fELF":
        raise ValueError(f"{label} is not an ELF executable")
    if data[4] != 2 or data[5] != 1:
        raise ValueError(f"{label} is not a 64-bit little-endian ELF executable")
    e_type, e_machine = struct.unpack_from("<HH", data, 16)
    if e_type not in (2, 3) or e_machine != 183:
        raise ValueError(
            f"{label} is not an AArch64 ELF executable (e_type={e_type}, e_machine={e_machine})"
        )
    if require_static:
        e_phoff = struct.unpack_from("<Q", data, 32)[0]
        e_phentsize, e_phnum = struct.unpack_from("<HH", data, 54)
        if e_phnum > 0:
            if e_phentsize < 4 or e_phoff + e_phentsize * e_phnum > len(data):
                raise ValueError(f"{label} has truncated ELF program headers")
            for i in range(e_phnum):
                p_type = struct.unpack_from("<I", data, e_phoff + i * e_phentsize)[0]
                if p_type == PT_INTERP:
                    raise ValueError(
                        f"{label} is dynamically linked (has PT_INTERP); bin/launch must be static"
                    )


def verify_aarch64_elf_file(path: Path, require_static: bool = False) -> None:
    if not path.is_file():
        raise ValueError(f"{path} does not exist or is not a regular file")
    verify_aarch64_elf_bytes(path.read_bytes(), str(path), require_static=require_static)


def find_mksquashfs() -> str:
    found = shutil.which("mksquashfs")
    if found:
        return found
    for cand in ("/opt/homebrew/bin/mksquashfs", "/usr/local/bin/mksquashfs", "/usr/bin/mksquashfs"):
        if Path(cand).is_file() and os.access(cand, os.X_OK):
            return cand
    raise RuntimeError("mksquashfs not found on PATH (install squashfs-tools)")


def resolve_default_epoch(repo_root: Path) -> int:
    env_epoch = os.environ.get("SOURCE_DATE_EPOCH", "").strip()
    if env_epoch:
        return int(env_epoch)
    try:
        out = subprocess.check_output(
            ["git", "-C", str(repo_root), "log", "-1", "--format=%ct"],
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()
        if out:
            return int(out)
    except Exception:
        pass
    return 1700000000


def _set_tree_mtime(root: Path, epoch: int) -> None:
    paths = sorted(root.rglob("*"), key=lambda p: len(p.parts), reverse=True)
    for p in paths:
        os.utime(p, (epoch, epoch))
    os.utime(root, (epoch, epoch))


def verify_gzl(gzl_path: Path, expected_gizlet: Optional[Dict[str, Any]] = None) -> Dict[str, Any]:
    """Verifies a Schema 3 OpenBryo runtime .gzl archive end-to-end."""
    if not gzl_path.is_file():
        raise ValueError(f"missing .gzl file: {gzl_path}")

    with zipfile.ZipFile(gzl_path, "r") as zf:
        infos = zf.infolist()
        names = [info.filename for info in infos]
        if len(names) != len(set(names)):
            raise ValueError(f"{gzl_path}: duplicate entries in ZIP archive")

        for info in infos:
            if info.compress_type != zipfile.ZIP_STORED:
                raise ValueError(
                    f"{gzl_path}: entry {info.filename!r} is compressed ({info.compress_type}); expected ZIP_STORED"
                )
            if info.filename.startswith("/") or ".." in info.filename.split("/"):
                raise ValueError(f"{gzl_path}: unsafe archive entry path {info.filename!r}")
            mode = (info.external_attr >> 16) & 0o177777
            if (mode & 0o170000) == 0o120000:
                raise ValueError(f"{gzl_path}: symlink entry {info.filename!r} is forbidden")

        required_files = {"manifest.json", "bin/launch", "runtime.sqfs", "LICENSE", "NOTICE.md", "CHECKSUMS"}
        missing = sorted(required_files - set(names))
        if missing:
            raise ValueError(f"{gzl_path}: missing required files: {', '.join(missing)}")

        manifest = json.loads(zf.read("manifest.json").decode("utf-8"))
        if manifest.get("schema") != 3:
            raise ValueError(f"{gzl_path}: expected manifest schema 3, got {manifest.get('schema')!r}")
        if manifest.get("kind") != "runtime":
            raise ValueError(f"{gzl_path}: expected manifest kind 'runtime', got {manifest.get('kind')!r}")
        if manifest.get("runtime") != 1:
            raise ValueError(f"{gzl_path}: expected runtime = 1, got {manifest.get('runtime')!r}")
        if manifest.get("entry") != "bin/launch":
            raise ValueError(f"{gzl_path}: expected entry = 'bin/launch', got {manifest.get('entry')!r}")
        if manifest.get("rootfs") != "runtime.sqfs":
            raise ValueError(f"{gzl_path}: expected rootfs = 'runtime.sqfs', got {manifest.get('rootfs')!r}")

        for forbidden in FORBIDDEN_APP_FIELDS:
            if forbidden in manifest:
                raise ValueError(f"{gzl_path}: manifest contains forbidden app-only field {forbidden!r}")
        for meta_only in ("license", "links"):
            if meta_only in manifest:
                raise ValueError(f"{gzl_path}: manifest should not include gizlet.toml metadata field {meta_only!r}")

        if expected_gizlet is not None:
            expected_pkg = expected_gizlet["packages"][0]
            for key in ("id", "name", "version"):
                if manifest.get(key) != expected_gizlet.get(key):
                    raise ValueError(
                        f"{gzl_path}: manifest[{key!r}]={manifest.get(key)!r} != gizlet.toml {expected_gizlet.get(key)!r}"
                    )
            for key in ("target", "tier", "entry", "rootfs"):
                if manifest.get(key) != expected_pkg.get(key):
                    raise ValueError(
                        f"{gzl_path}: manifest[{key!r}]={manifest.get(key)!r} != gizlet.toml {expected_pkg.get(key)!r}"
                    )

        launch_info = zf.getinfo("bin/launch")
        launch_mode = (launch_info.external_attr >> 16) & 0o177777
        if launch_mode != 0o100755:
            raise ValueError(f"{gzl_path}: bin/launch mode is {oct(launch_mode)}, expected 0o100755")
        verify_aarch64_elf_bytes(zf.read("bin/launch"), "bin/launch", require_static=True)

        sqfs_info = zf.getinfo("runtime.sqfs")
        sqfs_mode = (sqfs_info.external_attr >> 16) & 0o177777
        if sqfs_mode != 0o100644:
            raise ValueError(f"{gzl_path}: runtime.sqfs mode is {oct(sqfs_mode)}, expected 0o100644")
        sqfs_bytes = zf.read("runtime.sqfs")
        if len(sqfs_bytes) < 4 or sqfs_bytes[:4] != b"hsqs":
            raise ValueError(f"{gzl_path}: runtime.sqfs does not start with SquashFS magic 'hsqs'")

        for doc in ("LICENSE", "NOTICE.md"):
            if not zf.read(doc).strip():
                raise ValueError(f"{gzl_path}: {doc} must not be empty")

        checksums_raw = zf.read("CHECKSUMS").decode("utf-8")
        recorded: Dict[str, str] = {}
        for line_no, line in enumerate(checksums_raw.splitlines(), start=1):
            if not line:
                continue
            parts = line.split("  ", 1)
            if len(parts) != 2 or len(parts[0]) != 64:
                raise ValueError(f"{gzl_path}: malformed CHECKSUMS line {line_no}: {line!r}")
            digest, rel = parts
            if rel in recorded:
                raise ValueError(f"{gzl_path}: duplicate CHECKSUMS entry for {rel!r}")
            recorded[rel] = digest

        expected_members = {n for n in names if n != "CHECKSUMS"}
        if set(recorded.keys()) != expected_members:
            raise ValueError(
                f"{gzl_path}: CHECKSUMS mismatch; missing={sorted(expected_members - set(recorded))}, "
                f"extra={sorted(set(recorded) - expected_members)}"
            )
        for rel, expected_digest in sorted(recorded.items()):
            actual_digest = sha256_bytes(zf.read(rel))
            if actual_digest != expected_digest:
                raise ValueError(
                    f"{gzl_path}: CHECKSUMS mismatch for {rel}: expected {expected_digest}, got {actual_digest}"
                )

    return manifest


def build_gzl(
    openbryo_bin: Path,
    launch_bin: Path,
    out_dir: Path,
    gizlet_toml: Path,
    license_path: Path,
    notice_path: Path,
    epoch: int,
) -> Path:
    verify_aarch64_elf_file(openbryo_bin, require_static=False)
    verify_aarch64_elf_file(launch_bin, require_static=True)
    if not license_path.is_file():
        raise ValueError(f"missing LICENSE file: {license_path}")
    if not notice_path.is_file():
        raise ValueError(f"missing NOTICE.md file: {notice_path}")

    gizlet = load_toml(gizlet_toml.read_text(encoding="utf-8"))
    manifest, extra_copies = build_manifest(gizlet, gizlet_toml)
    mksquashfs = find_mksquashfs()

    with TemporaryDirectory(prefix="openbryo-pack-") as tmp:
        tmp_path = Path(tmp)
        sqfs_root = tmp_path / "sqfs_root"
        stage = tmp_path / "stage"

        # 1. Stage SquashFS rootfs (bin/openbryo 0755, usr/share/doc/openbryo/copyright 0644)
        (sqfs_root / "bin").mkdir(parents=True, mode=0o755)
        (sqfs_root / "usr/share/doc/openbryo").mkdir(parents=True, mode=0o755)
        for d in (
            sqfs_root,
            sqfs_root / "bin",
            sqfs_root / "usr",
            sqfs_root / "usr/share",
            sqfs_root / "usr/share/doc",
            sqfs_root / "usr/share/doc/openbryo",
        ):
            d.chmod(0o755)

        staged_engine = sqfs_root / "bin/openbryo"
        shutil.copyfile(openbryo_bin, staged_engine)
        staged_engine.chmod(0o755)

        copyright_text = (
            license_path.read_text(encoding="utf-8").rstrip()
            + "\n\n---\n\n"
            + notice_path.read_text(encoding="utf-8").rstrip()
            + "\n"
        )
        copyright_dest = sqfs_root / "usr/share/doc/openbryo/copyright"
        copyright_dest.write_text(copyright_text, encoding="utf-8")
        copyright_dest.chmod(0o644)

        _set_tree_mtime(sqfs_root, epoch)

        # 2. Build deterministic zstd SquashFS image
        stage.mkdir(parents=True, mode=0o755)
        (stage / "bin").mkdir(parents=True, mode=0o755)
        sqfs_out = stage / manifest["rootfs"]
        env = dict(os.environ)
        env.pop("SOURCE_DATE_EPOCH", None)
        subprocess.run(
            [
                mksquashfs,
                str(sqfs_root),
                str(sqfs_out),
                "-comp",
                "zstd",
                "-noappend",
                "-no-xattrs",
                "-all-root",
                "-all-time",
                str(epoch),
                "-mkfs-time",
                str(epoch),
                "-no-progress",
                "-quiet",
            ],
            check=True,
            env=env,
        )
        sqfs_out.chmod(0o644)

        # 3. Stage outer .gzl contents
        (stage / "manifest.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
        (stage / "manifest.json").chmod(0o644)

        staged_launch = stage / manifest["entry"]
        staged_launch.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(launch_bin, staged_launch)
        staged_launch.chmod(0o755)

        shutil.copyfile(license_path, stage / "LICENSE")
        (stage / "LICENSE").chmod(0o644)
        shutil.copyfile(notice_path, stage / "NOTICE.md")
        (stage / "NOTICE.md").chmod(0o644)

        for src_file, rel_dest in extra_copies:
            dest_file = stage / rel_dest
            dest_file.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src_file, dest_file)
            dest_file.chmod(0o644)

        # 4. Write deterministic ZIP32 archive + CHECKSUMS
        out_dir.mkdir(parents=True, exist_ok=True)
        output = out_dir / "{id}-{version}-{target}-{tier}.gzl".format(**manifest)
        checksums = []
        with zipfile.ZipFile(output, "w", zipfile.ZIP_STORED, allowZip64=False) as archive:
            for path in sorted(stage.rglob("*")):
                if not path.is_file() or path.name == "CHECKSUMS":
                    continue
                if path.is_symlink():
                    raise ValueError(f"symlinks are not allowed in .gzl packages ({path})")
                relative = path.relative_to(stage).as_posix()
                checksums.append(f"{sha256_file(path)}  {relative}\n")
                data = path.read_bytes()
                info = zipfile.ZipInfo(relative, date_time=(1980, 1, 1, 0, 0, 0))
                mode = 0o100755 if (path.stat().st_mode & 0o111) else 0o100644
                info.external_attr = (mode & 0xFFFF) << 16
                info.create_system = 3  # Unix
                archive.writestr(info, data, compress_type=zipfile.ZIP_STORED)

            chk_bytes = "".join(checksums).encode("utf-8")
            chk_info = zipfile.ZipInfo("CHECKSUMS", date_time=(1980, 1, 1, 0, 0, 0))
            chk_info.external_attr = (0o100644 & 0xFFFF) << 16
            chk_info.create_system = 3
            archive.writestr(chk_info, chk_bytes, compress_type=zipfile.ZIP_STORED)

    verify_gzl(output, expected_gizlet=gizlet)
    return output


def main() -> None:
    parser = argparse.ArgumentParser(description="Package OpenBryo Schema 3 runtime .gzl archive")
    parser.add_argument("--openbryo-bin", required=True, type=Path, help="Path to AArch64 openbryo binary")
    parser.add_argument("--launch-bin", required=True, type=Path, help="Path to static AArch64 openbryo-launch binary")
    parser.add_argument("--out-dir", default=Path("dist"), type=Path, help="Output directory for .gzl (default: dist)")
    parser.add_argument("--epoch", type=int, default=None, help="Reproducible Unix timestamp for SquashFS")
    parser.add_argument(
        "--gizlet-toml",
        default=PROJECT_ROOT / "gizlet.toml",
        type=Path,
        help="Path to gizlet.toml (default: repo root)",
    )
    args = parser.parse_args()

    epoch = args.epoch if args.epoch is not None else resolve_default_epoch(PROJECT_ROOT)
    try:
        output = build_gzl(
            openbryo_bin=args.openbryo_bin,
            launch_bin=args.launch_bin,
            out_dir=args.out_dir,
            gizlet_toml=args.gizlet_toml,
            license_path=PROJECT_ROOT / "LICENSE",
            notice_path=PROJECT_ROOT / "NOTICE.md",
            epoch=epoch,
        )
    except Exception as exc:
        sys.exit(f"pack.py error: {exc}")

    print(f"Packed and verified {output} ({output.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
