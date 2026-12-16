# openbryo

Clean-room, pure-Rust reimplementation of the Bethesda Gamebryo (2006–2010) 3D RPG engine, targeting Gizlet ARM64 handhelds (RK3326 / H700 / A133P with OpenGL ES 3.0 + KMSDRM via Gizlet OS Runtime 1) and macOS desktop (OpenGL 3.3 Core).

## Clean-Room & IP Policy

- **100% pure Rust clean-room implementation**: no Win32 compatibility layers, no Direct3D 9 COM shims, no binary recompilation, and no proprietary game code.
- **Zero copyrighted assets in this repository**: no `.esm`, `.esp`, `.bsa`, `.nif`, `.kf`, `.dds`, `.exe`, `.fos`, `.bik`, or `.sdp` files are stored here (enforced by `.gitignore` and `cargo test`). Users supply their own legally owned game `Data/` directory at runtime via `--data`.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `openbryo-formats` | Pure-Rust parsers and math: BSA v104 archive & VFS, ESM/ESP record/GRUP reader, NIF `20.2.0.7` scene graph & mesh parser, DDS mip-skipping & DXT1/DXT3/DXT5/uncompressed decoder |
| `openbryo-world` | Terrain builder (`LAND` heightmap, normals, vertex colors, 4-quadrant `BTXT` + `ATXT`/`VTXT` alpha-splat layers) and interior/exterior scene batcher with persistent `REFR` support |
| `openbryo-gfx` | Minimal raw C-ABI SDL2 layer (linked on macOS, `dlopen("libSDL2-2.0.so.0")` on Linux), dynamic GL loader, dual GL 3.3 Core / GLES 3.0 shaders, frustum-culled multi-pass renderer with compact `RGB565` textures and VRAM tracking |
| `openbryo-app` | `openbryo` CLI binary, free-camera & GameController input, headless stats mode, and offscreen PPM screenshot capture |

## Building & Running

### macOS (Apple Silicon / Intel)

Install SDL2 (`brew install sdl2`), then:

```bash
cargo test --workspace
cargo run --release -p openbryo-app -- --data /path/to/FalloutNewVegas/Data --cell Goodsprings
```

### Linux AArch64 (Gizlet OS Runtime 1)

Linux builds load `libSDL2-2.0.so.0` dynamically at runtime via `dlopen`, requiring zero Linux SDL2 development headers or link-time `.so` files:

```bash
cargo zigbuild --target aarch64-unknown-linux-gnu.2.38 --release -p openbryo-app
```

## CLI Options

```
openbryo --data <DIR> [OPTIONS]

  --data <DIR>            Path to game Data/ directory (required)
  --cell <NAME|X,Y>       Interior cell EDID or exterior cell name/grid (default: Goodsprings)
  --world <EDID>          Worldspace EDID for exterior cells (default: WastelandNV)
  --radius <N>            Exterior cell grid radius around center cell (default: 1 -> 3x3)
  --max-tex <DIM>         Maximum texture dimension via DDS mip-skipping (default: 512)
  --compact-tex           Upload opaque textures as RGB565 (default: on)
  --no-compact-tex        Upload all textures as RGBA8
  --width <PX>            Viewport width (default: 1280)
  --height <PX>           Viewport height (default: 720)
  --cam <X,Y,Z,YAW,PITCH> Override camera position and orientation (degrees)
  --screenshot <FILE.ppm> Render a single frame to PPM and exit
  --headless-stats        Load scene and textures, print stats + VRAM budget, and exit
```

## Controls

| Input | Action |
| --- | --- |
| `W / A / S / D` or Left Stick | Move |
| Mouse drag / lock or Right Stick | Look |
| `Space` / `E` / `R1` | Fly up |
| `Ctrl` / `Q` / `L1` | Fly down |
| `Shift` | Sprint |
| `Tab` or Controller `Y` | Toggle `Goodsprings` ↔ `GSDocMitchellHouse` |
| `Esc` or `Select + Start` | Quit |
