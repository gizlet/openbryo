# openbryo

Clean-room, pure-Rust reimplementation of the Bethesda Gamebryo (2006–2010) 3D RPG engine, targeting Gizlet ARM64 handhelds (RK3326 / H700 / A133P with OpenGL ES 3.0 + KMSDRM via Gizlet OS Runtime 1) and macOS desktop (OpenGL 3.3 Core).

OpenBryo is in development. Campaign compatibility and physical handheld performance are still under test. On Gizlet OS, the separate [OpenBryo NV launcher](https://github.com/gizlet/openbryo-nv) installs this shared ARM64 runtime. Supply your own data on TF1 or TF2 and keep a separate save profile for testing.

See the [acceptance guide](ACCEPTANCE.md) for controller recordings, independent replay, local data validation and device checks.

## Clean-Room & IP Policy

- **100% pure Rust clean-room implementation**: no Win32 compatibility layers, no Direct3D 9 COM shims, no binary recompilation, and no proprietary game code.
- **Zero copyrighted assets in this repository**: no `.esm`, `.esp`, `.bsa`, `.nif`, `.kf`, `.dds`, `.exe`, `.fos`, `.bik`, `.sdp`, `.wav`, `.mp3`, `.ogg`, `.obidx`, `.obtex`, `.obcell`, or `.obmsh` files are stored here (enforced by `.gitignore` and `cargo test`). Users supply their own legally owned game `Data/` directory at runtime via `--data`.

## Architecture

| Crate | Responsibility |
| --- | --- |
| `openbryo-formats` | Pure-Rust parsers and math: BSA v104 archive & VFS, ESM/ESP record/GRUP reader (`STAT`/`DOOR`/`XTEL`/`LIGH`/`SOUN`/`CELL`/`XCLW`/`ACHR`/`ACRE`/`NPC_`/`CREA`/`RACE`/`ARMO`/`ARMA`/`HAIR`/`HDPT`/`EYES`/`LVLI`), NIF `20.2.0.7` scene graph + `NiSkinInstance`/`BSDismemberSkinInstance`/`NiSkinData` CPU skinning & skeleton parser, DDS mip-skipping & DXT1/DXT3/DXT5/uncompressed decoder (via `game-kit-pack`) |
| `openbryo-world` | Terrain builder (`LAND` heightmap, normals, vertex colors, 4-quadrant `BTXT` + `ATXT`/`VTXT` splats), spatial-grid walkable collision & first-person capsule controller (`physics`), NPC & creature assembly (`actors`), interactive `XTEL` door routing, point light extraction, water planes, core RPG state/dialogue/combat/save (`rpg`, `save`), and scene batcher |
| `openbryo-pack` | Offline handheld asset optimizer (`openbryo pack`, built on `game-kit-pack`): versioned binary ESM + dialogue index (`index.obidx`), pure-Rust Khronos GLES 3.0 ETC2 RGB8 & RGBA8 EAC mip-chained texture encoder/decoder/archive (`textures.obtex`), pre-baked static/LOD cells with aggressive re-batching & UV/silhouette-preserving QEM decimation (`cells/*.obcell`), standalone weapon viewmodel archive (`meshes.obmsh`), and automatic runtime detection (`PackedDataset`) |
| `openbryo-gfx` | Minimal raw C-ABI SDL2 window/input/audio layer, CPU glyph atlas, and PCM audio mixer (via `game-kit-host`, linked on macOS, `dlopen("libSDL2-2.0.so.0")` on Linux) plus backend-agnostic RHI (`game-kit-gfx` `v0.2.1` from [`gizlet/game-kit`](https://github.com/gizlet/game-kit): OpenGL 3.3 Core / GLES 3.0 and Vulkan 1.3, selectable via `GAME_KIT_GFX_BACKEND=gl\|vk`), offline-compiled single-source WGSL shaders (`crates/openbryo-gfx/shaders/` → GLSL 330 / GLSL 300 es / SPIR-V; desktop per-pixel 8 lights & handheld per-vertex 4 lights, dynamic Mojave time-of-day sky + stars/moon, animated ripple water), TTF/bitmap HUD + Pip-Boy 3000/Dialogue/Loot overlays, pure-Rust WAV/MP3 software audio mixer, native ETC2 upload when supported (with pure-Rust RGBA8 decode fallback), and compact VRAM tracking |
| `openbryo-app` | `openbryo` CLI binary & `openbryo pack` subcommand, walkable first-person RPG gameplay + door transitions, GameController input, automated `--test-walk-door`, `--test-rpg`, `--bench-pack`, headless stats mode, and offscreen PPM screenshot capture |

## Building & Running

### macOS (Apple Silicon / Intel)

Install SDL2 (`brew install sdl2`), then:

```bash
cargo test --workspace
cargo run --release -p openbryo-app -- --data /path/to/FalloutNewVegas/Data --title-screen
```

### Linux AArch64 (Gizlet OS Runtime 1)

Linux builds load `libSDL2-2.0.so.0` dynamically at runtime via `dlopen`, requiring zero Linux SDL2 development headers or link-time `.so` files (and zero native C audio libraries):

```bash
cargo zigbuild --target aarch64-unknown-linux-gnu.2.35 --release -p openbryo-app
```

## Offline Handheld Asset Packing (`openbryo pack`)

Pack v35 keeps quest stage entries (`QSDT`) separate so their conditions select the correct journal entry, rewards and faction changes. Use the original data or rebake with v35 before starting a campaign. The runtime reads v13–v34 packs, but their flattened quest results can grant conflicting rewards. v34 introduced NPC and creature death-item links (`INAM` → `LVLI`). v33 packs retain carried inventory and may include the optional dialogue emotion table.

`openbryo` runs directly on raw Bethesda `Data/` directories with zero preprocessing, OR on pre-baked handheld directories produced by `openbryo pack` (auto-detected via `<data>/.openbryo/pack.json`):

```bash
# Standalone handheld pack (zero .bsa/.esm files needed for packed cells; ~106 MiB for Goodsprings region)
openbryo pack \
  --input /path/to/FalloutNewVegas/Data \
  --output /path/to/PackedData \
  --max-tex 512 \
  --lod-ratio 0.65 \
  --radius 1 \
  --mode standalone

# Hybrid pack (default: links FalloutNV.esm + Fallout - Sound.bsa for unbaked-cell fallback)
openbryo pack --input /path/to/FalloutNewVegas/Data --output /path/to/PackedData

# Run normally — .openbryo/pack.json is detected automatically
openbryo --data /path/to/PackedData --title-screen

# Head-to-head benchmark (works on both raw and packed directories)
openbryo --data /path/to/PackedData --bench-pack
```

## CLI Options

```
openbryo --data <DIR> [OPTIONS]
openbryo pack --input <RAW_DATA_DIR> --output <PACKED_DATA_DIR> [PACK OPTIONS]

  --data <DIR>            Path to raw or packed game Data/ directory (required)
  --cell <NAME|X,Y>       Interior EDID or exterior grid for --quick-start. New Game uses the ESM opening marker.
  --world <EDID>          Worldspace EDID for exterior cells (default: WastelandNV)
  --radius <N>            Exterior cell grid radius around center cell (default: 1 -> 3x3)
  --hour <0.0..24.0>      Time of day in hours (default: 15.5 Mojave afternoon)
  --fly                   Start in Free-Fly noclip mode instead of Walk mode
  --no-hud                Hide 2D bitmap HUD overlay
  --no-audio              Disable SDL2 audio playback
  --no-intro              Skip automatic Doc Mitchell opening dialogue sequence
  --max-tex <DIM>         Maximum texture dimension via DDS mip-skipping (default: 512)
  --compact-tex           Upload opaque textures as RGB565 (default: on)
  --no-compact-tex        Upload all textures as RGBA8
  --width <PX>            Viewport width (default: 1280)
  --height <PX>           Viewport height (default: 720)
  --cam <X,Y,Z,YAW,PITCH> Override camera position and orientation (degrees)
  --screenshot <FILE.ppm> Render a single frame to PPM and exit
  --screenshot-ui <MODE>  Capture UI overlay: hud|intro|pause|pause-controls|dialogue|pipboy-*|vats|barter|lockpick|kf-pose
  --headless-stats        Load scene, actors and textures, print stats + VRAM budget, and exit
  --test-walk-door        Run automated M2 physics, XTEL door transition & actor verification
  --test-rpg              Run automated M3 RPG, dialogue, combat, save/load & perf tests
  --test-m4               Run automated M4 SCPT VM, .kf, V.A.T.S., Barter, Lockpick & Streaming tests
  --test-m5               Run automated M5 Intro, Quest Waypoint Compass, Holster & Controls tests
  --bench-pack            Run standardized startup, cell load, draw call & VRAM benchmark
```

## Controls

| Input (Handheld / Keyboard) | Action |
| --- | --- |
| Left Stick / `W A S D` | Walk / Move (Menus: navigate with repeat debounce) |
| Right Stick / Mouse | Look |
| `A` / `E` | Interact (Talk / Open Door / Take / Search / Lockpick; Menus: Confirm) |
| `B` / `Tab`, `P` | Pip-Boy 3000 (Menus: Back / Close) |
| `Y` / `Space` | Jump (Walk) / Fly up (Free-Fly) |
| `X` / `R` | Tap: Reload (or Draw/Holster when holstered/full) · Hold: Holster/Draw · Loot: Take All · V.A.T.S.: Execute |
| `R2` / Left Click | Fire / Attack (auto-draws weapon if holstered; V.A.T.S.: Execute) |
| `L2` / Right Click | Aim Down Sights (Zoom) |
| `R1` / `V` | V.A.T.S. (Menus: Next Tab / Pane) |
| `L1` / `Shift` | Sprint (1.6× speed; Menus: Previous Tab / Pane) |
| `L3` / `C`, `Ctrl` | Crouch / Sneak toggle |
| `D-Pad Up` / `3` | Quick-Use Stimpak |
| `R3` / `F` | Toggle first-person and third-person view |
| `D-Pad Left` / `Right` | Previous or next weapon. Keyboard `1` cycles forward. |
| `D-Pad Down` | Cycle compatible ammunition for a drawn weapon, or show the objective hint. Keyboard `2` cycles ammunition. |
| `Start` / `Esc` | Pause Menu (Resume, Quick Save/Load, Controls Guide, Debug Free-Fly, Quit) |
| `Select` | Open the Pip-Boy quest page |
| `H` | Toggle the HUD |
| `Select + Start` | Instant Quit to Gizlet OS |
| `F5` / `F9` | Quick Save / Quick Load |
| `[` / `]` | Scrub Mojave time of day backward / forward |
| `M` | Toggle audio mute |
