# Third-Party Notices and Licensing (`io.gizlet.runtime-openbryo`)

## OpenBryo Runtime

OpenBryo (`openbryo-app`, `openbryo-formats`, `openbryo-world`, `openbryo-pack`,
`openbryo-gfx`, `openbryo-launch`) is licensed under the **MIT License**. See `LICENSE`
in this package for the full license text.

### Zero Copyrighted Game Assets

This runtime package is a clean-room engine implementation and contains **no**
copyrighted game files, `.esm`/`.esp`/`.bsa` archives, meshes, textures, audio,
video, or game scripts. Users must supply their own legally obtained game data.

## Pure-Rust Dependencies

The `openbryo` engine binary is built in pure Rust with the following direct and
transitive open-source crates (all permissively licensed):

- `gizlet/game-kit` (`game-kit-gfx`, `game-kit-host`, `game-kit-pack`) — MIT
- `ab_glyph`, `ab_glyph_rasterizer`, `owned_ttf_parser`, `ttf-parser` — Apache-2.0 / MIT
- `ash`, `libloading` — MIT / Apache-2.0 / ISC
- `encoding_rs`, `simdutf8` — Apache-2.0 / MIT
- `flate2`, `miniz_oxide`, `zlib-rs`, `crc32fast`, `adler2`, `simd-adler32` — MIT / Apache-2.0 / Zlib
- `lewton`, `ogg`, `byteorder`, `tinyvec` — MIT / Apache-2.0 / BSD-3-Clause / Zlib
- `nanomp3`, `nanomp3-core` — MIT / Apache-2.0
- `libc` — MIT / Apache-2.0
- `serde`, `serde_json`, `itoa`, `memchr`, `zmij` — MIT / Apache-2.0
- `sha2`, `digest`, `crypto-common`, `block-buffer`, `cpufeatures`, `generic-array`, `typenum` — MIT / Apache-2.0
- Built-in pure-Rust `etc2` texture compression/decompression in `openbryo-pack` — MIT

## Static Launcher & Runtime Packaging

- `bin/launch` (`openbryo-launch`) uses Rust `std` only (zero external crates) and is
  statically linked against **musl libc** (MIT License) for `aarch64-unknown-linux-musl`.
- `runtime.sqfs` is compressed with **zstd** (BSD-3-Clause / GPL-2.0 dual-licensed format)
  via `mksquashfs`.

## Gizlet OS Runtime 1 Libraries (Not Bundled)

`bin/openbryo` inside `runtime.sqfs` does not bundle system libraries; at runtime it
links or dynamically opens (`dlopen`) shared libraries provided by Gizlet OS Runtime 1:

- GNU C Library (`libc.so.6`, `libm.so.6`) and `libgcc_s.so.1`
- `libSDL2-2.0.so.0` (loaded dynamically via `dlopen`)
- Mesa EGL / OpenGL ES / Vulkan drivers and ALSA
