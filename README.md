# openbryo

Clean-room, pure-Rust reimplementation of the Bethesda Gamebryo (2006–2010) 3D RPG engine, targeting Gizlet ARM64 handhelds (RK3326 / H700 / A133P with OpenGL ES 3.0 + KMSDRM via Gizlet OS Runtime 1) and macOS desktop (OpenGL 3.3 Core).

## Clean-Room & IP Policy

- **100% pure Rust clean-room implementation**: no Win32 compatibility layers, no Direct3D 9 COM shims, no binary recompilation, and no proprietary game code.
- **Zero copyrighted assets in this repository**: no `.esm`, `.esp`, `.bsa`, `.nif`, `.kf`, `.dds`, `.exe`, `.fos`, `.bik`, `.sdp`, `.wav`, `.mp3`, or `.ogg` files are stored here (enforced by `.gitignore` and `cargo test`). Users supply their own legally owned game `Data/` directory at runtime via `--data`.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `openbryo-formats` | Pure-Rust parsers and math: BSA v104 archive & VFS, ESM/ESP record/GRUP reader (`STAT`/`DOOR`/`XTEL`/`LIGH`/`SOUN`/`CELL`/`XCLW`/`ACHR`/`ACRE`/`NPC_`/`CREA`/`RACE`/`ARMO`/`ARMA`/`HAIR`/`HDPT`/`EYES`/`LVLI`), NIF `20.2.0.7` scene graph + `NiSkinInstance`/`BSDismemberSkinInstance`/`NiSkinData` CPU skinning & skeleton parser, DDS mip-skipping & DXT1/DXT3/DXT5/uncompressed decoder |
| `openbryo-world` | Terrain builder (`LAND` heightmap, normals, vertex colors, 4-quadrant `BTXT` + `ATXT`/`VTXT` splats), spatial-grid walkable collision & first-person capsule controller (`physics`), NPC & creature assembly (`actors`), interactive `XTEL` door routing, point light extraction, water planes, and scene batcher |
| `openbryo-gfx` | Minimal raw C-ABI SDL2 window/input/audio layer (linked on macOS, `dlopen("libSDL2-2.0.so.0")` on Linux), dynamic GL loader, dual GL 3.3 Core / GLES 3.0 FP16-safe shaders (8 active point lights, dynamic Mojave time-of-day sky + stars/moon, animated ripple water), embedded 8×8 bitmap HUD, pure-Rust WAV/MP3 software audio mixer, and compact `RGB565` VRAM tracking |
| `openbryo-app` | `openbryo` CLI binary, walkable first-person exploration + door transitions, GameController input, automated `--test-walk-door` verification, headless stats mode, and offscreen PPM screenshot capture |

## Building & Running

### macOS (Apple Silicon / Intel)

Install SDL2 (`brew install sdl2`), then:

```bash
cargo test --workspace
cargo run --release -p openbryo-app -- --data /path/to/FalloutNewVegas/Data --cell GSDocMitchellHouse
```

### Linux AArch64 (Gizlet OS Runtime 1)

Linux builds load `libSDL2-2.0.so.0` dynamically at runtime via `dlopen`, requiring zero Linux SDL2 development headers or link-time `.so` files (and zero native C audio libraries):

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
  --hour <0.0..24.0>      Time of day in hours (default: 15.5 Mojave afternoon)
  --fly                   Start in Free-Fly noclip mode instead of Walk mode
  --no-hud                Hide 2D bitmap HUD overlay
  --no-audio              Disable SDL2 audio playback
  --max-tex <DIM>         Maximum texture dimension via DDS mip-skipping (default: 512)
  --compact-tex           Upload opaque textures as RGB565 (default: on)
  --no-compact-tex        Upload all textures as RGBA8
  --width <PX>            Viewport width (default: 1280)
  --height <PX>           Viewport height (default: 720)
  --cam <X,Y,Z,YAW,PITCH> Override camera position and orientation (degrees)
  --screenshot <FILE.ppm> Render a single frame to PPM and exit
  --headless-stats        Load scene, actors and textures, print stats + VRAM budget, and exit
  --test-walk-door        Run automated M2 physics, XTEL door transition & actor verification
```

## Controls

| Input | Action |
| --- | --- |
| `W / A / S / D` or Left Stick | Walk / Move |
| Mouse click (lock) / drag or Right Stick | Look |
| `E` or Controller `A` | Open targeted `XTEL` door (transition cells) |
| `Space` or Controller `X` | Jump (Walk) / Fly up (Free-Fly) |
| `C` / `Ctrl` or Controller `B` | Crouch (Walk) / Fly down (Free-Fly) |
| `Shift` | Sprint |
| `F` or Controller `L3` | Toggle Walk ↔ Free-Fly noclip mode |
| `[` / `]` | Scrub Mojave time of day backward / forward |
| `H` | Toggle 2D HUD overlay |
| `M` | Toggle audio mute |
| `Tab` or Controller `Y` | Cycle `Goodsprings` → `GSDocMitchellHouse` → `GSProspectorSaloonInterior` |
| `Esc` or `Select + Start` | Release mouse / Quit |
