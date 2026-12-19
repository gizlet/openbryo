#!/usr/bin/env python3
"""Unit and integration tests for Schema 3 OpenBryo runtime packaging and launcher CLI.

Python 3.9+ standard library only. Supports optional `--gzl <path>` to verify a
built `.gzl` artifact alongside unit tests.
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
from typing import Optional
import unittest
import zipfile

SCRIPTS_DIR = Path(__file__).resolve().parent
PROJECT_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import manifest as manifest_mod  # noqa: E402
import pack as pack_mod  # noqa: E402

GZL_UNDER_TEST: Optional[Path] = None


def minimal_aarch64_elf(e_machine: int = 183, with_pt_interp: bool = False) -> bytes:
    """Builds a minimal 64-bit little-endian ELF header (optionally with PT_INTERP)."""
    if not with_pt_interp:
        hdr = bytearray(64)
        hdr[0:4] = b"\x7fELF"
        hdr[4] = 2  # ELFCLASS64
        hdr[5] = 1  # ELFDATA2LSB
        hdr[6] = 1  # EV_CURRENT
        struct.pack_into("<HH", hdr, 16, 3, e_machine)  # ET_DYN
        return bytes(hdr)

    # 64-byte ELF header + one 56-byte PT_INTERP program header
    buf = bytearray(64 + 56)
    buf[0:4] = b"\x7fELF"
    buf[4] = 2
    buf[5] = 1
    buf[6] = 1
    struct.pack_into("<HH", buf, 16, 3, e_machine)
    struct.pack_into("<Q", buf, 32, 64)  # e_phoff
    struct.pack_into("<HH", buf, 54, 56, 1)  # e_phentsize=56, e_phnum=1
    struct.pack_into("<I", buf, 64, 3)  # p_type = PT_INTERP
    return bytes(buf)


def write_synthetic_gzl(
    dest: Path,
    manifest_obj: dict,
    launch_bytes: bytes,
    launch_mode: int = 0o100755,
    sqfs_bytes: bytes = b"hsqs" + b"\x00" * 64,
    tamper_checksum: bool = False,
) -> None:
    files = {
        "manifest.json": (json.dumps(manifest_obj, indent=2).encode("utf-8") + b"\n", 0o100644),
        "bin/launch": (launch_bytes, launch_mode),
        "runtime.sqfs": (sqfs_bytes, 0o100644),
        "LICENSE": (b"MIT License\n", 0o100644),
        "NOTICE.md": (b"# Notice\n", 0o100644),
    }
    checksum_lines = []
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_STORED, allowZip64=False) as zf:
        for rel in sorted(files):
            data, mode = files[rel]
            digest = hashlib.sha256(data).hexdigest()
            if tamper_checksum and rel == "runtime.sqfs":
                digest = "0" * 64
            checksum_lines.append(f"{digest}  {rel}\n")
            info = zipfile.ZipInfo(rel, date_time=(1980, 1, 1, 0, 0, 0))
            info.external_attr = (mode & 0xFFFF) << 16
            info.create_system = 3
            zf.writestr(info, data, compress_type=zipfile.ZIP_STORED)
        chk_info = zipfile.ZipInfo("CHECKSUMS", date_time=(1980, 1, 1, 0, 0, 0))
        chk_info.external_attr = (0o100644 & 0xFFFF) << 16
        chk_info.create_system = 3
        zf.writestr(chk_info, "".join(checksum_lines).encode("utf-8"), compress_type=zipfile.ZIP_STORED)


def find_unsquashfs() -> Optional[str]:
    found = shutil.which("unsquashfs")
    if found:
        return found
    for cand in ("/opt/homebrew/bin/unsquashfs", "/usr/local/bin/unsquashfs", "/usr/bin/unsquashfs"):
        if Path(cand).is_file() and os.access(cand, os.X_OK):
            return cand
    return None


def find_host_launcher_bin() -> Optional[Path]:
    target_roots = []
    env_target = os.environ.get("CARGO_TARGET_DIR")
    if env_target:
        target_roots.append(Path(env_target))
    target_roots.append(PROJECT_ROOT / "target")
    for root in target_roots:
        for profile in ("release", "debug"):
            cand = root / profile / "openbryo-launch"
            if cand.is_file() and os.access(cand, os.X_OK):
                return cand
    return None


class PackagingTests(unittest.TestCase):
    def test_toml_fallback_parser_matches_gizlet_toml(self) -> None:
        raw = (PROJECT_ROOT / "gizlet.toml").read_text(encoding="utf-8")
        parsed_fallback = manifest_mod.parse_toml_fallback(raw)
        self.assertEqual(parsed_fallback["id"], "io.gizlet.runtime-openbryo")
        self.assertEqual(parsed_fallback["kind"], "runtime")
        self.assertEqual(parsed_fallback["runtime"], 1)
        self.assertEqual(parsed_fallback["names"]["zh-CN"], "OpenBryo 引擎运行时")
        self.assertEqual(len(parsed_fallback["packages"]), 1)
        self.assertEqual(parsed_fallback["packages"][0]["entry"], "bin/launch")
        self.assertEqual(parsed_fallback["packages"][0]["rootfs"], "runtime.sqfs")

        if manifest_mod.tomllib is not None:
            self.assertEqual(parsed_fallback, manifest_mod.tomllib.loads(raw))

    def test_manifest_emits_strict_schema3_runtime(self) -> None:
        with TemporaryDirectory() as tmp:
            out = Path(tmp) / "manifest.json"
            subprocess.run(
                [sys.executable, str(SCRIPTS_DIR / "manifest.py"), str(PROJECT_ROOT / "gizlet.toml"), str(out)],
                check=True,
            )
            m = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(m["schema"], 3)
            self.assertEqual(m["kind"], "runtime")
            self.assertEqual(m["id"], "io.gizlet.runtime-openbryo")
            self.assertEqual(m["name"], "OpenBryo Runtime")
            self.assertEqual(m["runtime"], 1)
            self.assertEqual(m["target"], "aarch64-unknown-linux-gnu")
            self.assertEqual(m["tier"], "lite")
            self.assertEqual(m["entry"], "bin/launch")
            self.assertEqual(m["rootfs"], "runtime.sqfs")
            self.assertEqual(m["color"], "#c88628")
            self.assertIn("zh-CN", m["names"])
            self.assertIn("zh-CN", m["descriptions"])
            self.assertLessEqual(len(m["description"]), 500)

            for forbidden in manifest_mod.FORBIDDEN_APP_FIELDS:
                self.assertNotIn(forbidden, m)
            self.assertNotIn("license", m)
            self.assertNotIn("links", m)

    def test_manifest_rejects_forbidden_app_fields(self) -> None:
        base = manifest_mod.load_toml((PROJECT_ROOT / "gizlet.toml").read_text(encoding="utf-8"))
        for field in manifest_mod.FORBIDDEN_APP_FIELDS:
            bad = json.loads(json.dumps(base))
            bad[field] = "bad"
            with self.assertRaises(ValueError, msg=f"should reject app-only field {field!r}"):
                manifest_mod.build_manifest(bad, Path("gizlet.toml"))

    def test_verify_gzl_accepts_valid_and_rejects_corrupted_archives(self) -> None:
        gizlet = manifest_mod.load_toml((PROJECT_ROOT / "gizlet.toml").read_text(encoding="utf-8"))
        valid_manifest, _ = manifest_mod.build_manifest(gizlet, PROJECT_ROOT / "gizlet.toml")

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            good = root / "good.gzl"
            write_synthetic_gzl(good, valid_manifest, minimal_aarch64_elf())
            verified = pack_mod.verify_gzl(good, expected_gizlet=gizlet)
            self.assertEqual(verified["id"], "io.gizlet.runtime-openbryo")

            # Reject shell script as bin/launch
            bad_script = root / "bad_script.gzl"
            write_synthetic_gzl(bad_script, valid_manifest, b"#!/bin/sh\necho hi\n")
            with self.assertRaisesRegex(ValueError, "ELF"):
                pack_mod.verify_gzl(bad_script)

            # Reject x86_64 ELF as bin/launch
            bad_arch = root / "bad_arch.gzl"
            write_synthetic_gzl(bad_arch, valid_manifest, minimal_aarch64_elf(e_machine=62))
            with self.assertRaisesRegex(ValueError, "AArch64"):
                pack_mod.verify_gzl(bad_arch)

            # Reject dynamically linked bin/launch (with PT_INTERP)
            bad_dyn = root / "bad_dyn.gzl"
            write_synthetic_gzl(bad_dyn, valid_manifest, minimal_aarch64_elf(with_pt_interp=True))
            with self.assertRaisesRegex(ValueError, "static"):
                pack_mod.verify_gzl(bad_dyn)

            # Reject non-executable bin/launch mode
            bad_mode = root / "bad_mode.gzl"
            write_synthetic_gzl(bad_mode, valid_manifest, minimal_aarch64_elf(), launch_mode=0o100644)
            with self.assertRaisesRegex(ValueError, "0o100755"):
                pack_mod.verify_gzl(bad_mode)

            # Reject bad SquashFS magic
            bad_sqfs = root / "bad_sqfs.gzl"
            write_synthetic_gzl(bad_sqfs, valid_manifest, minimal_aarch64_elf(), sqfs_bytes=b"NOTSQFS")
            with self.assertRaisesRegex(ValueError, "hsqs"):
                pack_mod.verify_gzl(bad_sqfs)

            # Reject tampered CHECKSUMS
            bad_chk = root / "bad_chk.gzl"
            write_synthetic_gzl(bad_chk, valid_manifest, minimal_aarch64_elf(), tamper_checksum=True)
            with self.assertRaisesRegex(ValueError, "CHECKSUMS"):
                pack_mod.verify_gzl(bad_chk)

            # Reject forbidden app field in manifest.json
            bad_manifest = dict(valid_manifest)
            bad_manifest["category"] = "game"
            bad_cat = root / "bad_cat.gzl"
            write_synthetic_gzl(bad_cat, bad_manifest, minimal_aarch64_elf())
            with self.assertRaisesRegex(ValueError, "forbidden"):
                pack_mod.verify_gzl(bad_cat)

    def test_pack_end_to_end_deterministic_when_mksquashfs_available(self) -> None:
        try:
            pack_mod.find_mksquashfs()
        except RuntimeError:
            self.skipTest("mksquashfs not installed")

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            engine_bin = root / "openbryo"
            launch_bin = root / "openbryo-launch"
            engine_bin.write_bytes(minimal_aarch64_elf(with_pt_interp=True))
            engine_bin.chmod(0o755)
            launch_bin.write_bytes(minimal_aarch64_elf(with_pt_interp=False))
            launch_bin.chmod(0o755)

            dist1 = root / "dist1"
            dist2 = root / "dist2"
            for out_dir in (dist1, dist2):
                subprocess.run(
                    [
                        sys.executable,
                        str(SCRIPTS_DIR / "pack.py"),
                        "--openbryo-bin",
                        str(engine_bin),
                        "--launch-bin",
                        str(launch_bin),
                        "--out-dir",
                        str(out_dir),
                        "--epoch",
                        "1700000000",
                    ],
                    check=True,
                )

            gzls1 = list(dist1.glob("*.gzl"))
            gzls2 = list(dist2.glob("*.gzl"))
            self.assertEqual(len(gzls1), 1)
            self.assertEqual(len(gzls2), 1)
            self.assertEqual(gzls1[0].name, gzls2[0].name)
            self.assertEqual(gzls1[0].read_bytes(), gzls2[0].read_bytes())

            gizlet = manifest_mod.load_toml((PROJECT_ROOT / "gizlet.toml").read_text(encoding="utf-8"))
            pack_mod.verify_gzl(gzls1[0], expected_gizlet=gizlet)

    def test_openbryo_launch_cli_behavior_if_built(self) -> None:
        launcher = find_host_launcher_bin()
        if launcher is None:
            self.skipTest("host openbryo-launch binary not built yet")

        ver = subprocess.run([str(launcher), "--version"], check=True, capture_output=True, text=True)
        self.assertTrue(ver.stdout.strip().startswith("io.gizlet.runtime-openbryo "), ver.stdout)

        help_res = subprocess.run([str(launcher), "--help"], check=True, capture_output=True, text=True)
        self.assertIn("openbryo-launch run", help_res.stdout)

        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            app_view = root / "view/app"
            tf1_data = root / "tf1/Data"
            save_dir = root / "save"
            fake_bin = root / "fake-openbryo"

            (app_view / "Data/.openbryo").mkdir(parents=True)
            (app_view / "Data/.openbryo/pack.json").write_text("{}", encoding="utf-8")
            (tf1_data / ".openbryo").mkdir(parents=True)
            (tf1_data / ".openbryo/pack.json").write_text("{}", encoding="utf-8")
            fake_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_bin.chmod(0o755)

            # Reject path traversal
            bad = subprocess.run(
                [
                    str(launcher),
                    "run",
                    f"--dir={app_view}",
                    "--entry=../escape",
                    f"--save={save_dir}",
                    "--dry-run",
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad.returncode, 0)

            # Verify TF1 priority and JSON dry-run output
            env = dict(os.environ)
            env["OPENBRYO_BIN"] = str(fake_bin)
            env["GIZLET_ASSET_GAMEDATA_PATH"] = str(tf1_data)
            env.pop("GIZLET_RUNNER_ROOT", None)
            env.pop("GIZLET_RUNTIME_1", None)
            env.pop("GIZLET_LANG", None)
            dry = subprocess.run(
                [
                    str(launcher),
                    "run",
                    f"--dir={app_view}",
                    "--entry=Data/.openbryo/pack.json",
                    f"--save={save_dir}",
                    "--dry-run",
                ],
                check=True,
                capture_output=True,
                text=True,
                env=env,
            )
            plan = json.loads(dry.stdout)
            self.assertEqual(Path(plan["data_dir"]).resolve(), (app_view / "Data").resolve())
            self.assertIn("--title-screen", plan["args"])
            self.assertIn("--compact-tex", plan["args"])
            self.assertEqual(plan["env"]["GIZLET_LANG"], "zh-CN")

    def test_real_gzl_artifact_when_provided(self) -> None:
        if GZL_UNDER_TEST is None:
            return
        gizlet = manifest_mod.load_toml((PROJECT_ROOT / "gizlet.toml").read_text(encoding="utf-8"))
        manifest = pack_mod.verify_gzl(GZL_UNDER_TEST, expected_gizlet=gizlet)
        expected_name = "{id}-{version}-{target}-{tier}.gzl".format(**manifest)
        self.assertEqual(GZL_UNDER_TEST.name, expected_name)

        unsquashfs = find_unsquashfs()
        if unsquashfs is not None:
            with TemporaryDirectory() as tmp:
                sqfs_path = Path(tmp) / "runtime.sqfs"
                with zipfile.ZipFile(GZL_UNDER_TEST, "r") as zf:
                    sqfs_path.write_bytes(zf.read("runtime.sqfs"))
                listing = subprocess.check_output([unsquashfs, "-ll", str(sqfs_path)], text=True)
                self.assertIn("squashfs-root/bin/openbryo", listing)
                self.assertIn("squashfs-root/usr/share/doc/openbryo/copyright", listing)


def main() -> None:
    global GZL_UNDER_TEST
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--gzl", type=Path, default=None)
    known, remaining = parser.parse_known_args()
    GZL_UNDER_TEST = known.gzl
    unittest.main(argv=[sys.argv[0], *remaining])


if __name__ == "__main__":
    main()
