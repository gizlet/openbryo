#!/usr/bin/env bash
# CI build, test, ELF audit, and Schema 3 runtime .gzl packaging script (ubuntu-24.04-arm).
set -euo pipefail

project=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$project"

target_dir="${CARGO_TARGET_DIR:-$project/target}"
musl_target="aarch64-unknown-linux-musl"

echo "==> 1. Running workspace release tests"
cargo test --locked --workspace --release
python3 -B scripts/test_acceptance.py

echo "==> 2. Building openbryo (ARM64 GNU release)"
cargo build --locked --release -p openbryo-app --bin openbryo

echo "==> 3. Building openbryo-launch (static ARM64 musl release)"
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+crt-static" \
    cargo build --locked --release --target "$musl_target" -p openbryo-launch --bin openbryo-launch

openbryo_src="$target_dir/release/openbryo"
launch_src="$target_dir/$musl_target/release/openbryo-launch"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

openbryo_bin="$work/openbryo"
launch_bin="$work/openbryo-launch"
cp "$openbryo_src" "$openbryo_bin"
cp "$launch_src" "$launch_bin"
chmod 0755 "$openbryo_bin" "$launch_bin"

echo "==> 4. Stripping and auditing ELF binaries"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$openbryo_bin" || strip "$openbryo_bin"
    strip --strip-unneeded "$launch_bin" || strip "$launch_bin"
fi

# Verify bin/launch is fully static
if command -v ldd >/dev/null 2>&1; then
    ldd_launch=$(ldd "$launch_bin" 2>&1 || true)
    echo "ldd openbryo-launch: $ldd_launch"
    if ! printf '%s\n' "$ldd_launch" | grep -qiE 'not a dynamic executable|statically linked'; then
        echo "ERROR: openbryo-launch is not statically linked!" >&2
        exit 1
    fi
fi
if command -v readelf >/dev/null 2>&1; then
    if readelf -lW "$launch_bin" | grep -q 'INTERP'; then
        echo "ERROR: openbryo-launch has a PT_INTERP program header!" >&2
        readelf -lW "$launch_bin" >&2
        exit 1
    fi
fi

# Verify openbryo links ONLY core glibc / libgcc_s / libm / libdl / libpthread / librt
if command -v readelf >/dev/null 2>&1; then
    needed=$(readelf -dW "$openbryo_bin" | sed -n 's/.*(NEEDED).*Shared library: \[\(.*\)\]/\1/p')
    echo "openbryo DT_NEEDED:"
    printf '  %s\n' $needed
    for lib in $needed; do
        case "$lib" in
            libc.so.6|libm.so.6|libgcc_s.so.1|libdl.so.2|libpthread.so.0|librt.so.1|ld-linux-aarch64.so.1)
                ;;
            *)
                echo "ERROR: openbryo links unexpected shared library: $lib" >&2
                exit 1
                ;;
        esac
    done
    if readelf -dW "$openbryo_bin" | grep -qE '\((RPATH|RUNPATH)\)'; then
        echo "ERROR: openbryo contains unexpected RPATH/RUNPATH:" >&2
        readelf -dW "$openbryo_bin" | grep -E '\((RPATH|RUNPATH)\)' >&2
        exit 1
    fi
elif command -v ldd >/dev/null 2>&1; then
    ldd_out=$(ldd "$openbryo_bin")
    echo "$ldd_out"
    if printf '%s\n' "$ldd_out" | grep -qiE 'homebrew|/opt/|/usr/local/'; then
        echo "ERROR: openbryo links non-system library!" >&2
        exit 1
    fi
fi

echo "==> 5. Packaging Schema 3 runtime .gzl"
rm -rf "$project/dist"
python3 scripts/pack.py \
    --openbryo-bin "$openbryo_bin" \
    --launch-bin "$launch_bin" \
    --out-dir "$project/dist"

gzls=("$project"/dist/io.gizlet.runtime-openbryo-*.gzl)
if [ "${#gzls[@]}" -ne 1 ] || [ ! -f "${gzls[0]}" ]; then
    echo "ERROR: expected exactly one .gzl package in $project/dist" >&2
    ls -la "$project/dist" >&2 || true
    exit 1
fi

echo "==> 6. Verifying packaged .gzl and packaging test suite"
python3 scripts/test_packaging.py --gzl "${gzls[0]}"

ls -lh "${gzls[0]}"
