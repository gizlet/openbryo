//! Static-batch + dynamic-actor RHI renderer (OpenGL 3.3 Core / GLES 3.0 / Vulkan 1.3 via
//! `game-kit-gfx`) with compact RGB565/ETC2 textures, 8 active point lights, dynamic Mojave
//! sky/time-of-day, animated water, crisp 2D HUD, exact VRAM accounting, frustum culling,
//! and offscreen PPM screenshots.

use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::path::Path;

use game_kit_gfx::{
    slice_as_bytes, Bindings, BlendState, BufferDesc, BufferId, BufferKind, BufferUsage, CullMode,
    DepthState, Filter, FrontFace, GfxCaps, GfxDevice, IndexType, LoadOp, Pass, PassAction,
    PipelineDesc, PipelineId, PolygonOffset, Primitive, RenderTargetDesc, RenderTargetId,
    SamplerDesc, ShaderId, StoreOp, TextureDesc, TextureFormat, TextureId, TextureMip, VertexAttr,
    VertexBufferLayout, VertexFormat, VertexStep, Wrap,
};
use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::{
    WatrRecord, LIGH_FLAG_FLICKER, LIGH_FLAG_FLICKER_SLOW, LIGH_FLAG_PULSE, LIGH_FLAG_PULSE_SLOW,
};
use openbryo_formats::lod::{LodTileKey, LodTileKind};
use openbryo_formats::math::{Aabb, Frustum, Mat3, Mat4, Transform, Vec3};
use openbryo_formats::nif::{parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions};
use openbryo_formats::normalize_vfs_path;
use openbryo_pack::etc2::{decode_etc2_rgba, EncodedEtc2Texture, Etc2Format};
use openbryo_pack::oblod::LodPack;
use openbryo_pack::obmsh::MeshPack;
use openbryo_pack::obtex::TexturePack;
use openbryo_world::actors::SkinBatchRig;
use openbryo_world::director::ImadComposite;
use openbryo_world::effects::{ParticleInstance, ParticlePool, SurfaceDecal};
use openbryo_world::lod::{WorldLodManager, LOD_MAX_ACTIVE_TILES, LOD_MAX_MEMORY_BYTES};
use openbryo_world::rpg::ActorRenderPose;
use openbryo_world::save::GraphicsTier;
use openbryo_world::scene::{lerp_transform_smooth, refr_transform, PointLight, Scene, WaterPlane};
use openbryo_world::terrain::{
    filter_grass_instances_for_tier, GrassInstance, DESKTOP_GRASS_FADE_DIST,
    HANDHELD_GRASS_FADE_DIST, HANDHELD_MAX_GRASS_INSTANCES,
};
use openbryo_world::{AlphaMode, MaterialProps, TextureTarget, Vertex};

use crate::font::{FontAtlas, FontConfig};
use crate::hud::{HudRenderer, HudState, LoadingUiState, UiOverlay};
use crate::i18n::UiLang;
use crate::shader::{
    self, BackdropUniforms, BlitUniforms, BloomUniforms, DepthDrawUniforms, DepthFrameUniforms,
    GrassDrawUniforms, ParticleFrameUniforms, ParticleQuadVertex, PostFxUniforms, ShadowUniforms,
    SkinBonesUniforms, SkinVertex, SkyUniforms, SsaoUniforms, WaterUniforms, WorldDrawUniforms,
    WorldFrameUniforms, MAX_POINT_LIGHTS, MAX_SKIN_BONES,
};

/// Runtime rendering quality tier (`Auto` resolves to `Desktop` on macOS/desktop and `Handheld`
/// on Linux ARM64 / OpenGL ES handhelds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderTier {
    #[default]
    Auto,
    Handheld,
    Desktop,
}

impl RenderTier {
    /// Resolve `Auto` to a concrete runtime tier (`Desktop` or `Handheld`).
    pub fn resolve(self) -> Self {
        match self {
            Self::Auto => {
                if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
                    Self::Handheld
                } else if cfg!(any(target_os = "macos", target_os = "windows", target_arch = "x86_64")) {
                    Self::Desktop
                } else {
                    Self::Handheld
                }
            }
            other => other,
        }
    }

    /// Resolve `Auto` taking GPU caps (`is_gles`) into account.
    pub fn resolve_for_caps(self, is_gles: bool) -> Self {
        match self {
            Self::Auto if is_gles => Self::Handheld,
            other => other.resolve(),
        }
    }

    #[inline]
    pub fn is_desktop(self) -> bool {
        self.resolve() == Self::Desktop
    }

    #[inline]
    pub const fn from_graphics_tier(g: GraphicsTier) -> Self {
        match g {
            GraphicsTier::Auto => Self::Auto,
            GraphicsTier::Handheld => Self::Handheld,
            GraphicsTier::Desktop => Self::Desktop,
        }
    }

    #[inline]
    pub const fn to_graphics_tier(self) -> GraphicsTier {
        match self {
            Self::Auto => GraphicsTier::Auto,
            Self::Handheld => GraphicsTier::Handheld,
            Self::Desktop => GraphicsTier::Desktop,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        GraphicsTier::from_str_lossy(raw).map(Self::from_graphics_tier)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Handheld => "handheld",
            Self::Desktop => "desktop",
        }
    }
}

/// Per-actor `EFSH` membrane fill + rim-edge glow overlay passed into world shaders.
#[derive(Clone, Copy, Debug, Default)]
pub struct EfshDrawOverlay {
    pub fill_rgba: [f32; 4],
    pub edge_rgba: [f32; 4],
    pub edge_falloff: f32,
}

impl EfshDrawOverlay {
    #[inline]
    pub fn is_active(&self) -> bool {
        self.fill_rgba[3] > 0.005 || self.edge_rgba[3] > 0.005
    }
}

/// Desktop offscreen `POSTFX` + bloom parameters (authentic `IMGS` grading + `IMAD` overlays/blur).
#[derive(Clone, Copy, Debug)]
pub struct PostFxParams {
    pub bloom_strength: f32,
    pub imgs_saturation: f32,
    pub imgs_brightness: f32,
    pub imgs_contrast: f32,
    pub imgs_tint_color: [f32; 3],
    pub imgs_tint_amount: f32,
    pub imad_fade_rgba: [f32; 4],
    pub imad_tint_rgba: [f32; 4],
    pub blur_strength: f32,
    pub vignette_strength: f32,
    pub splatter_alpha: f32,
}

impl Default for PostFxParams {
    fn default() -> Self {
        Self {
            bloom_strength: 0.45,
            imgs_saturation: 1.0,
            imgs_brightness: 1.0,
            imgs_contrast: 1.0,
            imgs_tint_color: [0.0; 3],
            imgs_tint_amount: 0.0,
            imad_fade_rgba: [0.0; 4],
            imad_tint_rgba: [0.0; 4],
            blur_strength: 0.0,
            vignette_strength: 0.0,
            splatter_alpha: 0.0,
        }
    }
}

impl PostFxParams {
    pub fn from_imad_composite(comp: &ImadComposite, bloom_strength: f32) -> Self {
        Self {
            bloom_strength,
            imgs_saturation: comp.imgs_saturation.clamp(0.0, 2.5),
            imgs_brightness: comp.imgs_brightness.clamp(0.25, 2.5),
            imgs_contrast: comp.imgs_contrast.clamp(0.25, 2.5),
            imgs_tint_color: comp.imgs_tint_color,
            imgs_tint_amount: comp.imgs_tint_amount.clamp(0.0, 1.0),
            imad_fade_rgba: comp.imad_only_fade_rgba,
            imad_tint_rgba: comp.imad_only_tint_rgba,
            blur_strength: comp.blur_strength.clamp(0.0, 1.0),
            vignette_strength: comp.vignette_strength.clamp(0.0, 1.0),
            splatter_alpha: comp.splatter_alpha.clamp(0.0, 1.0),
        }
    }
}

/// Data-driven water surface styling derived from Bethesda `WATR` records.
#[derive(Clone, Debug)]
pub struct WaterStyle {
    pub shallow_color: [f32; 3],
    pub deep_color: [f32; 3],
    pub reflection_color: [f32; 3],
    pub opacity: f32,
    pub reflective: bool,
    pub fog_near: f32,
    pub fog_far: f32,
    pub noise_tex: Option<String>,
}

impl Default for WaterStyle {
    fn default() -> Self {
        Self {
            shallow_color: [0.18, 0.36, 0.36],
            deep_color: [0.07, 0.20, 0.24],
            reflection_color: [0.58, 0.72, 0.84],
            opacity: 0.74,
            reflective: true,
            fog_near: 40.0,
            fog_far: 950.0,
            noise_tex: None,
        }
    }
}

impl WaterStyle {
    pub fn from_watr(w: &WatrRecord) -> Self {
        let refl = [
            w.reflection_color[0] as f32 / 255.0,
            w.reflection_color[1] as f32 / 255.0,
            w.reflection_color[2] as f32 / 255.0,
        ];
        let noise_tex = if !w.noise_tex.trim().is_empty() {
            let norm = openbryo_formats::normalize_vfs_path(&w.noise_tex);
            if norm.starts_with("textures\\") {
                Some(norm)
            } else {
                Some(format!("textures\\{norm}"))
            }
        } else {
            None
        };
        Self {
            shallow_color: w.shallow_rgb(),
            deep_color: w.deep_rgb(),
            reflection_color: if refl[0] + refl[1] + refl[2] > 0.02 {
                refl
            } else {
                [0.58, 0.72, 0.84]
            },
            opacity: w.opacity_f32().clamp(0.35, 0.96),
            reflective: w.is_reflective(),
            fog_near: if w.fog_near.is_finite() && w.fog_near >= 0.0 {
                w.fog_near
            } else {
                40.0
            },
            fog_far: if w.fog_far.is_finite() && w.fog_far > 40.0 {
                w.fog_far
            } else {
                950.0
            },
            noise_tex,
        }
    }
}

/// Cap persistent cross-cell GPU texture cache strictly (`<= 64 MiB` on Linux handhelds,
/// `<= 256 MiB` on Desktop macOS/PC) with real `glDeleteTextures` eviction on tile/cell transitions.
#[cfg(target_os = "linux")]
pub const MAX_TEXTURE_CACHE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(not(target_os = "linux"))]
pub const MAX_TEXTURE_CACHE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub fov_y_deg: f32,
    pub z_near: f32,
    pub z_far: f32,
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        Vec3::new(yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()).normalize_or_z()
    }

    pub fn right(&self) -> Vec3 {
        self.forward().cross(Vec3::Z).normalize_or_z()
    }

    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward()).normalize_or_z()
    }

    pub fn view_matrix(&self) -> Mat4 {
        Mat4::look_at(self.pos, self.pos.add(self.forward()), Vec3::Z)
    }

    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        Mat4::perspective(self.fov_y_deg.to_radians(), aspect, self.z_near, self.z_far)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MojaveEnvironment {
    pub sun_dir: Vec3,
    pub light_dir: Vec3,
    pub moon_dir: Vec3,
    pub sun_color: [f32; 3],
    pub ambient_color: [f32; 3],
    pub sky_top: [f32; 3],
    pub sky_mid: [f32; 3],
    pub sky_horizon: [f32; 3],
    pub clouds_lower: [f32; 3],
    pub clouds_upper: [f32; 3],
    pub cloud_speed: f32,
    pub cloud_coverage: f32,
    pub ground_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
    pub night_factor: f32,
}

impl MojaveEnvironment {
    /// Compute smooth Mojave Desert sun, sky gradient, moonlight, and fog colors for `hour` in `0.0..24.0`.
    pub fn from_hour(hour: f32) -> Self {
        let h = hour.rem_euclid(24.0);

        // Sun elevation peaks at 12:30, rises around 6:00 (+X East), sets around 19:00 (-X West).
        let sun_angle = ((h - 6.0) / 13.0) * std::f32::consts::PI;
        let elev = sun_angle.sin(); // >0 during day, <0 at night
        let east_west = sun_angle.cos(); // +1 East at 6:00, -1 West at 19:00
        let sun_dir = Vec3::new(east_west * 0.92, -0.34, elev * 0.90).normalize_or_z();
        let moon_dir = Vec3::new(-east_west * 0.55, 0.42, 0.72).normalize_or_z();

        struct Key {
            h: f32,
            top: [f32; 3],
            mid: [f32; 3],
            hor: [f32; 3],
            sun: [f32; 3],
            amb: [f32; 3],
            gnd: [f32; 3],
            fog: [f32; 3],
            night: f32,
        }

        const KEYS: &[Key] = &[
            Key {
                h: 0.0,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
            Key {
                h: 5.0,
                top: [0.05, 0.07, 0.18],
                mid: [0.15, 0.13, 0.25],
                hor: [0.28, 0.19, 0.24],
                sun: [0.30, 0.26, 0.30],
                amb: [0.28, 0.27, 0.34],
                gnd: [0.22, 0.20, 0.22],
                fog: [0.22, 0.17, 0.22],
                night: 0.75,
            },
            Key {
                h: 6.2,
                top: [0.18, 0.30, 0.56],
                mid: [0.66, 0.44, 0.40],
                hor: [0.96, 0.60, 0.36],
                sun: [1.14, 0.68, 0.40],
                amb: [0.46, 0.40, 0.36],
                gnd: [0.44, 0.34, 0.26],
                fog: [0.84, 0.58, 0.40],
                night: 0.06,
            },
            Key {
                h: 9.0,
                top: [0.20, 0.48, 0.84],
                mid: [0.48, 0.70, 0.90],
                hor: [0.84, 0.80, 0.69],
                sun: [1.08, 0.98, 0.84],
                amb: [0.50, 0.49, 0.46],
                gnd: [0.56, 0.46, 0.35],
                fog: [0.82, 0.76, 0.64],
                night: 0.0,
            },
            Key {
                h: 12.5,
                top: [0.17, 0.44, 0.84],
                mid: [0.44, 0.68, 0.90],
                hor: [0.84, 0.80, 0.70],
                sun: [1.14, 1.05, 0.90],
                amb: [0.54, 0.52, 0.49],
                gnd: [0.60, 0.48, 0.36],
                fog: [0.83, 0.78, 0.68],
                night: 0.0,
            },
            Key {
                h: 15.5,
                top: [0.23, 0.47, 0.78],
                mid: [0.56, 0.68, 0.80],
                hor: [0.88, 0.76, 0.58],
                sun: [1.12, 0.95, 0.74],
                amb: [0.52, 0.48, 0.43],
                gnd: [0.58, 0.44, 0.32],
                fog: [0.84, 0.74, 0.58],
                night: 0.0,
            },
            Key {
                h: 18.4,
                top: [0.15, 0.20, 0.44],
                mid: [0.76, 0.37, 0.23],
                hor: [0.99, 0.54, 0.22],
                sun: [1.30, 0.62, 0.25],
                amb: [0.46, 0.35, 0.29],
                gnd: [0.46, 0.30, 0.20],
                fog: [0.86, 0.50, 0.28],
                night: 0.04,
            },
            Key {
                h: 19.7,
                top: [0.06, 0.09, 0.22],
                mid: [0.24, 0.15, 0.25],
                hor: [0.42, 0.21, 0.19],
                sun: [0.38, 0.25, 0.24],
                amb: [0.30, 0.26, 0.31],
                gnd: [0.22, 0.19, 0.20],
                fog: [0.25, 0.17, 0.20],
                night: 0.68,
            },
            Key {
                h: 21.2,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
            Key {
                h: 24.0,
                top: [0.02, 0.04, 0.11],
                mid: [0.04, 0.07, 0.15],
                hor: [0.08, 0.10, 0.17],
                sun: [0.22, 0.27, 0.38],
                amb: [0.24, 0.28, 0.38],
                gnd: [0.16, 0.17, 0.22],
                fog: [0.07, 0.09, 0.15],
                night: 1.0,
            },
        ];

        let mut i = 0usize;
        while i + 1 < KEYS.len() && h > KEYS[i + 1].h {
            i += 1;
        }
        let a = &KEYS[i];
        let b = &KEYS[(i + 1).min(KEYS.len() - 1)];
        let span = (b.h - a.h).max(1e-4);
        let t = ((h - a.h) / span).clamp(0.0, 1.0);
        // Smoothstep for gentle twilight transitions
        let s = t * t * (3.0 - 2.0 * t);

        let lerp3 = |x: [f32; 3], y: [f32; 3]| {
            [
                x[0] + (y[0] - x[0]) * s,
                x[1] + (y[1] - x[1]) * s,
                x[2] + (y[2] - x[2]) * s,
            ]
        };

        let night_factor = a.night + (b.night - a.night) * s;
        let light_dir = if sun_dir.z >= 0.04 {
            sun_dir
        } else {
            moon_dir
        };

        let sky_top = lerp3(a.top, b.top);
        let sky_mid = lerp3(a.mid, b.mid);
        let sky_horizon = lerp3(a.hor, b.hor);
        let sun_color = lerp3(a.sun, b.sun);
        let clouds_lower = [
            (sky_horizon[0] * 0.55 + sun_color[0] * 0.35 + 0.10 * (1.0 - night_factor)).min(1.0),
            (sky_horizon[1] * 0.55 + sun_color[1] * 0.32 + 0.09 * (1.0 - night_factor)).min(1.0),
            (sky_horizon[2] * 0.55 + sun_color[2] * 0.28 + 0.12 * (1.0 - night_factor)).min(1.0),
        ];
        let clouds_upper = [
            (sun_color[0] * 0.72 + sky_mid[0] * 0.28 + 0.16 * (1.0 - night_factor)).min(1.0),
            (sun_color[1] * 0.70 + sky_mid[1] * 0.28 + 0.16 * (1.0 - night_factor)).min(1.0),
            (sun_color[2] * 0.65 + sky_mid[2] * 0.32 + 0.18 * (1.0 - night_factor)).min(1.0),
        ];

        Self {
            sun_dir,
            light_dir,
            moon_dir,
            sun_color,
            ambient_color: lerp3(a.amb, b.amb),
            sky_top,
            sky_mid,
            sky_horizon,
            clouds_lower,
            clouds_upper,
            cloud_speed: 0.24,
            cloud_coverage: 0.72 - night_factor * 0.38,
            ground_color: lerp3(a.gnd, b.gnd),
            fog_color: lerp3(a.fog, b.fog),
            fog_near: 4500.0,
            fog_far: 16500.0,
            night_factor,
        }
    }

    /// Build a live exterior `MojaveEnvironment` directly from a sampled `FalloutNV.esm` `WTHR`
    /// `WeatherAtmosphere` blended with authentic solar/lunar direction for `hour`.
    pub fn from_weather(hour: f32, w: &openbryo_world::layer3::WeatherAtmosphere) -> Self {
        let base = Self::from_hour(hour);
        let clouds_lower = if w.clouds_lower[0] + w.clouds_lower[1] + w.clouds_lower[2] > 0.04 {
            w.clouds_lower
        } else {
            base.clouds_lower
        };
        let clouds_upper = if w.clouds_upper[0] + w.clouds_upper[1] + w.clouds_upper[2] > 0.04 {
            w.clouds_upper
        } else {
            base.clouds_upper
        };
        Self {
            sun_dir: base.sun_dir,
            light_dir: base.light_dir,
            moon_dir: base.moon_dir,
            sun_color: w.sun_color,
            ambient_color: w.ambient_color,
            sky_top: w.sky_top,
            sky_mid: w.sky_mid,
            sky_horizon: w.sky_horizon,
            clouds_lower,
            clouds_upper,
            cloud_speed: w.cloud_speed.max(0.06),
            cloud_coverage: if w.is_dust_storm {
                0.85
            } else {
                0.76 - w.night_factor * 0.40
            },
            ground_color: w.ground_color,
            fog_color: w.fog_color,
            fog_near: w.fog_near,
            fog_far: w.fog_far,
            night_factor: w.night_factor,
        }
    }

    pub fn format_clock(hour: f32) -> String {
        let h = hour.rem_euclid(24.0);
        let hh = h.floor() as u32 % 24;
        let mm = ((h - hh as f32) * 60.0).floor() as u32 % 60;
        format!("{hh:02}:{mm:02}")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub draw_calls: usize,
    pub triangles: usize,
    pub culled_batches: usize,
    pub dist_culled_batches: usize,
    pub active_point_lights: usize,
    pub grass_instances_drawn: usize,
    pub decals_drawn: usize,
    pub particles_drawn: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ViewmodelAnim {
    /// Walk bob phase (radians) & amplitude (0..1).
    pub bob_phase: f32,
    pub bob_amount: f32,
    /// Recoil kickback (0..1), decays quickly after firing.
    pub recoil: f32,
    /// Reload dip (0..1).
    pub reload_dip: f32,
    /// ADS aim blend (0=hip, 1=iron-sights center).
    pub aim_blend: f32,
    /// Transient muzzle-flash intensity (0..1), injects a warm dynamic point light.
    pub muzzle_flash: f32,
    /// Smooth equip/unequip/holster raise-lower dip (0=ready, 1=lowered below viewport).
    pub equip_dip: f32,
    /// Smooth melee swing progress (0=idle, >0=active swing arc).
    pub melee_swing: f32,
    /// Hide 1st-person viewmodel & hands (e.g. while in 3rd-person camera mode).
    pub hidden: bool,
    /// Optional clamped positional delta (in camera right/fwd/up units) from `_1stperson` `.kf` `Weapon` bone.
    pub rig_offset: [f32; 3],
    /// Inverse `Camera1st` skeleton transform (`cam_skel.inverse()`) for unified bone-aligned Pass 6.
    pub rig_cam_inv: Option<Transform>,
    /// `Weapon` bone world transform in 1st-person skeleton space for 1:1 bone-aligned weapon placement.
    pub rig_weapon_world: Option<Transform>,
    /// Draw 1st-person skinned arms/sleeves/gloves/Pip-Boy even when unarmed (`viewmodel == None`).
    pub draw_hands: bool,
    /// Camera look-delta sway `(yaw_sway, pitch_sway)`, clamped `±1.8`.
    pub sway: [f32; 2],
    /// Strafe banking roll in degrees, clamped `±3.2°`.
    pub strafe_roll: f32,
    /// Downward Z landing impact shock dip (0..1.5).
    pub land_dip: f32,
    /// Tactical sprint lower + inward cant blend (0..1).
    pub sprint_blend: f32,
    /// 2nd-order spring recoil pitch angle in degrees.
    pub recoil_pitch: f32,
    /// 2nd-order spring recoil yaw kick in degrees.
    pub recoil_yaw: f32,
    /// Continuous clock (seconds) for subtle figure-8 idle breathing.
    pub idle_phase: f32,
}

/// Damped 2nd-order spring controller for 1st-person weapon inertia, recoil, landing shock,
/// strafe banking, tactical sprint cant, and subtle recoverable camera pitch punch.
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewmodelFeelSpring {
    pub recoil_pos: f32,
    pub recoil_vel: f32,
    pub recoil_pitch: f32,
    pub recoil_pitch_vel: f32,
    pub recoil_yaw: f32,
    pub recoil_yaw_vel: f32,
    pub land_dip: f32,
    pub land_dip_vel: f32,
    pub sway: [f32; 2],
    pub strafe_roll: f32,
    pub sprint_blend: f32,
    pub idle_phase: f32,
    cam_punch_recover_rem: f32,
    cam_punch_recover_rate: f32,
    shot_parity: u32,
}

impl ViewmodelFeelSpring {
    /// Weapon class recoil scale (`1hp` 0.65, `2hr`/`2ha` 1.0, `2hh`/shotgun/revolver 1.35, melee 0.45).
    pub fn weapon_class_scale(anim_prefix: &str, edid: &str, is_melee: bool) -> f32 {
        if is_melee {
            return 0.45;
        }
        let low = edid.to_ascii_lowercase();
        if anim_prefix == "2hh"
            || low.contains("shotgun")
            || low.contains("revolver")
            || low.contains("magnum")
            || low.contains("sequoia")
            || low.contains("antimateriel")
        {
            return 1.35;
        }
        match anim_prefix {
            "1hp" | "1ha" => 0.65,
            "2hr" | "2ha" | "2hl" => 1.0,
            _ => 0.85,
        }
    }

    /// Feed frame camera look deltas (in degrees) into critically damped weapon sway.
    pub fn feed_look_delta(&mut self, dx_deg: f32, dy_deg: f32) {
        if dx_deg.is_finite() {
            self.sway[0] = (self.sway[0] + dx_deg * 0.16).clamp(-1.8, 1.8);
        }
        if dy_deg.is_finite() {
            self.sway[1] = (self.sway[1] + dy_deg * 0.16).clamp(-1.8, 1.8);
        }
    }

    /// Trigger a landing impact shock dip proportional to `impact_speed`.
    pub fn trigger_landing(&mut self, impact_speed: f32) {
        if impact_speed > 95.0 {
            let mag = ((impact_speed - 95.0) / 360.0).clamp(0.18, 1.0);
            self.land_dip_vel += mag * 14.0;
        }
    }

    /// Trigger a 2nd-order spring recoil impulse; returns the immediate upward camera pitch punch
    /// in degrees (`+0.8°..+2.2°` for firearms, `0.0` for melee) whose 65% recovery runs over `0.18s`.
    pub fn trigger_shot(&mut self, class_scale: f32, is_melee: bool) -> f32 {
        let s = class_scale.clamp(0.3, 1.8);
        self.recoil_vel += 14.5 * s;
        self.recoil_pitch_vel += 78.0 * s;
        let yaw_sign = if (self.shot_parity & 1) == 0 { 1.0 } else { -1.0 };
        self.recoil_yaw_vel += yaw_sign * 22.0 * s;
        self.shot_parity = self.shot_parity.wrapping_add(1);
        if is_melee {
            0.0
        } else {
            let punch_deg = (1.35 * s).clamp(0.8, 2.2);
            self.cam_punch_recover_rem = (self.cam_punch_recover_rem + punch_deg * 0.65).min(4.0);
            self.cam_punch_recover_rate = self.cam_punch_recover_rem / 0.18;
            punch_deg
        }
    }

    /// Advance all 2nd-order viewmodel springs and write the resulting parameters into `vm`.
    /// Returns the camera pitch recovery delta (degrees to subtract from `player.pitch_deg`).
    pub fn step(
        &mut self,
        dt: f32,
        strafe_in: f32,
        sprinting: bool,
        vm: &mut ViewmodelAnim,
    ) -> f32 {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return 0.0;
        }
        const RECOIL_K: f32 = 140.0;
        const RECOIL_C: f32 = 18.0;
        const LAND_K: f32 = 120.0;
        const LAND_C: f32 = 16.0;

        let substeps = if dt > 0.025 { 2 } else { 1 };
        let h = dt / (substeps as f32);
        for _ in 0..substeps {
            let a_pos = -RECOIL_K * self.recoil_pos - RECOIL_C * self.recoil_vel;
            self.recoil_vel += a_pos * h;
            self.recoil_pos += self.recoil_vel * h;

            let a_pitch = -RECOIL_K * self.recoil_pitch - RECOIL_C * self.recoil_pitch_vel;
            self.recoil_pitch_vel += a_pitch * h;
            self.recoil_pitch += self.recoil_pitch_vel * h;

            let a_yaw = -RECOIL_K * self.recoil_yaw - RECOIL_C * self.recoil_yaw_vel;
            self.recoil_yaw_vel += a_yaw * h;
            self.recoil_yaw += self.recoil_yaw_vel * h;

            let a_land = -LAND_K * self.land_dip - LAND_C * self.land_dip_vel;
            self.land_dip_vel += a_land * h;
            self.land_dip += self.land_dip_vel * h;
        }

        let sway_decay = (-dt * 11.0).exp();
        self.sway[0] *= sway_decay;
        self.sway[1] *= sway_decay;
        if self.sway[0].abs() < 1e-4 {
            self.sway[0] = 0.0;
        }
        if self.sway[1].abs() < 1e-4 {
            self.sway[1] = 0.0;
        }

        let target_roll = (-strafe_in.clamp(-1.0, 1.0) * 2.8).clamp(-3.2, 3.2);
        self.strafe_roll += (target_roll - self.strafe_roll) * (dt * 10.0).min(1.0);

        let target_sprint = if sprinting { 1.0 } else { 0.0 };
        self.sprint_blend += (target_sprint - self.sprint_blend) * (dt * 9.0).min(1.0);
        self.idle_phase += dt;

        let mut cam_pitch_recover = 0.0f32;
        if self.cam_punch_recover_rem > 1e-4 {
            let step = (self.cam_punch_recover_rate * dt).min(self.cam_punch_recover_rem);
            self.cam_punch_recover_rem -= step;
            cam_pitch_recover = step;
        }

        vm.recoil = self.recoil_pos.clamp(0.0, 1.5);
        vm.recoil_pitch = self.recoil_pitch.clamp(-12.0, 16.0);
        vm.recoil_yaw = self.recoil_yaw.clamp(-6.0, 6.0);
        vm.sway = [
            self.sway[0].clamp(-1.8, 1.8),
            self.sway[1].clamp(-1.8, 1.8),
        ];
        vm.strafe_roll = self.strafe_roll.clamp(-3.2, 3.2);
        vm.land_dip = self.land_dip.clamp(-0.4, 1.5);
        vm.sprint_blend = self.sprint_blend.clamp(0.0, 1.0);
        vm.idle_phase = self.idle_phase;

        cam_pitch_recover
    }
}

/// Evaluate Bethesda `LIGH` flag modulation (`Flicker`, `FlickerSlow`, `Pulse`, `PulseSlow`).
/// Returns `(intensity_mult, radius_mult, color_tint_mult)`.
pub fn eval_light_modulation(flags: u32, time_sec: f32, phase: f32) -> (f32, f32, [f32; 3]) {
    let t = if time_sec.is_finite() { time_sec } else { 0.0 };
    if (flags & LIGH_FLAG_FLICKER) != 0 {
        // Fire/torches/sparks: 3-harmonic irregular wave -> intensity [0.76..1.14], radius [0.95..1.05],
        // subtle warm shift (g * 0.96, b * 0.90) on dips.
        let w = (t * 6.9 + phase).sin() * 0.50
            + (t * 13.3 + phase * 1.73).sin() * 0.30
            + (t * 21.7 + phase * 2.91).cos() * 0.20;
        let inten = (0.95 + 0.19 * w).clamp(0.76, 1.14);
        let rad = (1.0 + 0.05 * w).clamp(0.95, 1.05);
        let dip = (-w).clamp(0.0, 1.0);
        (inten, rad, [1.0, 1.0 - 0.04 * dip, 1.0 - 0.10 * dip])
    } else if (flags & LIGH_FLAG_FLICKER_SLOW) != 0 {
        // Candles/lanterns/burn barrels: smooth 2-harmonic -> intensity [0.84..1.08], radius [0.97..1.03].
        let w = (t * 2.4 + phase).sin() * 0.65 + (t * 4.9 + phase * 1.61).cos() * 0.35;
        let inten = (0.96 + 0.12 * w).clamp(0.84, 1.08);
        let rad = (1.0 + 0.03 * w).clamp(0.97, 1.03);
        (inten, rad, [1.0, 1.0, 1.0])
    } else if (flags & LIGH_FLAG_PULSE) != 0 {
        // Neon signs/beacons: crisp raised-cosine pulse (~2.6 Hz) -> intensity [0.42..1.06].
        let u = 0.5 + 0.5 * (t * 2.6 * std::f32::consts::TAU + phase).cos();
        let inten = (0.42 + 0.64 * u).clamp(0.42, 1.06);
        (inten, 1.0, [1.0, 1.0, 1.0])
    } else if (flags & LIGH_FLAG_PULSE_SLOW) != 0 {
        // Vault/emergency lamps: slow breathing sine (~0.65 Hz) -> intensity [0.55..1.05].
        let u = 0.5 + 0.5 * (t * 0.65 * std::f32::consts::TAU + phase).sin();
        let inten = (0.55 + 0.50 * u).clamp(0.55, 1.05);
        (inten, 1.0, [1.0, 1.0, 1.0])
    } else {
        (1.0, 1.0, [1.0, 1.0, 1.0])
    }
}

/// One transient 3D dynamic world prop draw (physical gore gib chunk or brass shell casing).
#[derive(Clone, Debug)]
pub struct DynamicPropDraw {
    /// VFS/pack NIF model path (empty string selects procedural meat chunk or brass casing).
    pub model_path: String,
    pub is_casing: bool,
    pub pos: Vec3,
    pub rot_euler: Vec3,
    pub scale: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct TracerVfx {
    pub start: Vec3,
    pub end: Vec3,
    pub color: [f32; 3],
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct DynamiteVfx {
    pub pos: Vec3,
    pub fuse_frac: f32,
    pub rot_euler: Vec3,
    pub is_mine: bool,
    pub armed: bool,
    pub beep_flash: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct ExplosionVfx {
    pub pos: Vec3,
    pub radius: f32,
    pub progress: f32,
    pub alpha: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpactKind {
    Spark,
    Blood,
    Dust,
}

#[derive(Clone, Copy, Debug)]
pub struct ImpactVfx {
    pub pos: Vec3,
    pub normal: Vec3,
    pub kind: ImpactKind,
    /// Normalized lifetime progress (`0.0` = instant of hit, `1.0` = dissipated).
    pub progress: f32,
    pub alpha: f32,
}

#[derive(Clone, Debug, Default)]
pub struct WorldVfxFrame {
    pub tracers: Vec<TracerVfx>,
    pub dynamites: Vec<DynamiteVfx>,
    pub explosions: Vec<ExplosionVfx>,
    pub impacts: Vec<ImpactVfx>,
}

/// World-space XY coordinates of the New Vegas Strip / Lucky 38 Tower in `WastelandNV`
/// (approx exterior grid `(-4, 24)` -> `~30° NNE` from Goodsprings `(-18, 0)`).
pub const LUCKY38_WORLD_XY: [f32; 2] = [-16384.0, 98304.0];

/// Compute compass bearing in degrees `[0, 360)` (`0 = North +Y`, `90 = East +X`)
/// from an exterior world XY position toward the Lucky 38 Tower on the New Vegas Strip.
pub fn compute_lucky38_bearing_deg(cam_x: f32, cam_y: f32) -> f32 {
    let dx = LUCKY38_WORLD_XY[0] - cam_x;
    let dy = LUCKY38_WORLD_XY[1] - cam_y;
    if dx * dx + dy * dy < 1.0 {
        return 30.0;
    }
    dx.atan2(dy).to_degrees().rem_euclid(360.0)
}

/// Build the static exterior **Mojave Distant Skyline** mesh (1 opaque indexed draw call,
/// guaranteed `< 2,500` triangles): 360° dual-ridge desert mountains smoothly blended into
/// the Mojave horizon fog across dawn/day/sunset/night, plus the iconic **New Vegas Strip
/// & glowing Lucky 38 Casino Tower** silhouette at `lucky38_bearing_deg` (~NNE from Goodsprings).
pub fn build_mojave_skyline_mesh(
    env: &MojaveEnvironment,
    lucky38_bearing_deg: f32,
) -> (Vec<Vertex>, Vec<u32>) {
    let mut verts: Vec<Vertex> = Vec::with_capacity(1400);
    let mut indices: Vec<u32> = Vec::with_capacity(4800);

    // `world_opaque` scales `u_unlit` RGB by `1.45`, so divide non-emissive skyline colors by `1.45`
    // for exact 1:1 color matching against the sky dome and terrain horizon fog!
    let to_u8 = |c: [f32; 3]| -> [u8; 4] {
        [
            ((c[0] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((c[1] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((c[2] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            255,
        ]
    };
    let to_u8_alpha = |c: [f32; 3], a: u8| -> [u8; 4] {
        [
            ((c[0] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((c[1] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((c[2] / 1.45).clamp(0.0, 1.0) * 255.0).round() as u8,
            a,
        ]
    };
    // Emissive neon lights keep full HDR `1.45x` brightness so Lucky 38 beacons glow vividly!
    let to_u8_emissive = |c: [f32; 3]| -> [u8; 4] {
        [
            (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            255,
        ]
    };
    let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
        let u = t.clamp(0.0, 1.0);
        [
            a[0] + (b[0] - a[0]) * u,
            a[1] + (b[1] - a[1]) * u,
            a[2] + (b[2] - a[2]) * u,
        ]
    };
    let mk_vert = |pos: Vec3, col: [u8; 4]| -> Vertex {
        Vertex {
            pos: pos.to_array(),
            normal: [0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: col,
        }
    };
    let push_quad = |verts: &mut Vec<Vertex>,
                     indices: &mut Vec<u32>,
                     p0: Vec3,
                     p1: Vec3,
                     p2: Vec3,
                     p3: Vec3,
                     c0: [u8; 4],
                     c1: [u8; 4],
                     c2: [u8; 4],
                     c3: [u8; 4]| {
        let base = verts.len() as u32;
        verts.push(mk_vert(p0, c0));
        verts.push(mk_vert(p1, c1));
        verts.push(mk_vert(p2, c2));
        verts.push(mk_vert(p3, c3));
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    let horiz_pt = |bearing_deg: f32, elev_deg: f32, r: f32| -> Vec3 {
        let b = bearing_deg.to_radians();
        let e = elev_deg.to_radians();
        Vec3::new(b.sin() * r, b.cos() * r, e.tan() * r)
    };

    let angle_diff = |a: f32, b: f32| -> f32 {
        let mut d = (a - b + 180.0).rem_euclid(360.0) - 180.0;
        if d <= -180.0 {
            d += 360.0;
        }
        d
    };

    let sunset_warmth =
        (1.0 - (env.sun_dir.z * 2.8).abs()).clamp(0.0, 1.0) * (1.0 - env.night_factor * 0.65);
    let neon_glow = (env.night_factor * 0.95 + sunset_warmth * 0.78).clamp(0.18, 1.0);
    let sun_az_deg = env.sun_dir.x.atan2(env.sun_dir.y).to_degrees().rem_euclid(360.0);

    // Horizon palette smoothly driven by `env.fog_color`, `env.sky_horizon`, and `env.ground_color`
    let floor_col = lerp3(env.ground_color, env.fog_color, 0.35);
    let far_base_col = lerp3(env.sky_horizon, env.fog_color, 0.55);
    let far_ridge_tint = if env.night_factor > 0.5 {
        [0.08, 0.09, 0.17]
    } else {
        lerp3([0.38, 0.23, 0.27], [0.46, 0.34, 0.28], 1.0 - sunset_warmth)
    };
    let far_peak_base = lerp3(far_ridge_tint, env.sky_horizon, 0.36);

    let near_base_col = lerp3(env.ground_color, env.fog_color, 0.28);
    let near_ridge_tint = if env.night_factor > 0.5 {
        [0.05, 0.06, 0.12]
    } else {
        lerp3([0.24, 0.14, 0.16], [0.36, 0.24, 0.18], 1.0 - sunset_warmth)
    };
    let near_peak_base = lerp3(near_ridge_tint, env.fog_color, 0.18);

    // 1. Outer Far Mojave Mountain Ring + Lower Desert Floor Skirt (144 segs -> 576 tris)
    let segs: usize = 144;
    let r_far = 14000.0f32;
    let far_ring_start = verts.len() as u32;
    for i in 0..=segs {
        let deg = (i as f32 / segs as f32) * 360.0;
        let rad = deg.to_radians();
        let d_strip = angle_diff(deg, lucky38_bearing_deg).abs();
        let valley_dip = 1.0 - 0.72 * (-(d_strip * d_strip) / (2.0 * 11.5 * 11.5)).exp();
        let ridge1 = 1.0 - (rad * 4.0 + 0.5).sin().abs();
        let ridge2 = 1.0 - (rad * 11.0 - 0.9).cos().abs();
        let h_raw = 3.2
            + 2.6 * ridge1
            + 1.7 * (rad * 2.0 + 0.4).sin()
            + 1.25 * ridge2
            + 0.72 * (rad * 19.0 - 0.3).cos()
            + 0.36 * (rad * 33.0 + 1.4).sin();
        let peak_elev = (h_raw.max(1.5) * valley_dip).clamp(1.0, 9.8);

        let sun_align = (angle_diff(deg, sun_az_deg).to_radians().cos() * 0.5 + 0.5).powf(2.0);
        let rim = lerp3(
            far_peak_base,
            env.sun_color,
            (0.28 * sunset_warmth + 0.08) * sun_align,
        );

        verts.push(mk_vert(horiz_pt(deg, -22.0, r_far), to_u8(floor_col)));
        verts.push(mk_vert(horiz_pt(deg, -0.4, r_far), to_u8(far_base_col)));
        verts.push(mk_vert(horiz_pt(deg, peak_elev, r_far), to_u8(rim)));
    }
    for i in 0..segs {
        let a = far_ring_start + (i as u32) * 3;
        let b = a + 3;
        indices.extend_from_slice(&[a, b, b + 1, a, b + 1, a + 1]);
        indices.extend_from_slice(&[a + 1, b + 1, b + 2, a + 1, b + 2, a + 2]);
    }

    // 2. Soft Feathered New Vegas Strip Neon Horizon Glow (smooth alpha=0 rim -> ZERO hard arc!)
    {
        let r_glow = 13200.0f32;
        let glow_a = ((0.30 + 0.42 * neon_glow) * 255.0).clamp(0.0, 195.0) as u8;
        let glow_rgb = [1.0, 0.76, 0.34];
        let c_idx = verts.len() as u32;
        verts.push(mk_vert(
            horiz_pt(lucky38_bearing_deg, 1.0, r_glow),
            to_u8_alpha(glow_rgb, glow_a),
        ));
        let fan_segs = 20usize;
        for k in 0..=fan_segs {
            let frac = (k as f32 / fan_segs as f32) * std::f32::consts::PI;
            let ang_off = frac.cos() * 14.5;
            let elev = -0.6 + frac.sin() * (5.2 + 2.8 * neon_glow);
            verts.push(mk_vert(
                horiz_pt(lucky38_bearing_deg + ang_off, elev, r_glow),
                to_u8_alpha([1.0, 0.62, 0.26], 0),
            ));
        }
        for k in 0..fan_segs {
            indices.extend_from_slice(&[c_idx, c_idx + 1 + k as u32, c_idx + 2 + k as u32]);
        }
    }

    // 3. Inner Near Mojave Foothill Mesas (112 segs -> 224 tris, craggy desert mesas opening for the Strip)
    let near_segs: usize = 112;
    let r_near = 12400.0f32;
    let near_ring_start = verts.len() as u32;
    for i in 0..=near_segs {
        let deg = (i as f32 / near_segs as f32) * 360.0;
        let rad = deg.to_radians();
        let d_strip = angle_diff(deg, lucky38_bearing_deg).abs();
        let valley_open = 1.0 - 0.86 * (-(d_strip * d_strip) / (2.0 * 9.8 * 9.8)).exp();
        let mesa = 1.0 - (rad * 6.0 - 0.4).sin().abs();
        let h_raw = 2.0
            + 1.45 * mesa
            + 0.95 * (rad * 3.0 + 1.8).sin()
            + 0.55 * (rad * 15.0 + 0.9).sin()
            + 0.28 * (rad * 27.0 - 1.2).cos();
        let elev = (h_raw.max(0.6) * valley_open).clamp(0.15, 5.4);

        let sun_align = (angle_diff(deg, sun_az_deg).to_radians().cos() * 0.5 + 0.5).powf(2.0);
        let peak_col = lerp3(near_peak_base, env.sun_color, 0.14 * sunset_warmth * sun_align);

        verts.push(mk_vert(horiz_pt(deg, -2.5, r_near), to_u8(near_base_col)));
        verts.push(mk_vert(horiz_pt(deg, elev, r_near), to_u8(peak_col)));
    }
    for i in 0..near_segs {
        let a = near_ring_start + (i as u32) * 2;
        let b = a + 2;
        indices.extend_from_slice(&[a, b, b + 1, a, b + 1, a + 1]);
    }

    // 4. Flanking New Vegas Strip Casino Skyline Silhouettes + Neon Window Bands
    let r_strip = 11800.0f32;
    let tower_dark = if env.night_factor > 0.5 {
        [0.09, 0.08, 0.14]
    } else {
        lerp3([0.24, 0.17, 0.21], env.fog_color, 0.30)
    };
    let tower_lit = lerp3(tower_dark, [0.55, 0.38, 0.30], 0.35 * sunset_warmth);
    let neon_gold = to_u8_emissive(lerp3([0.85, 0.70, 0.40], [1.0, 0.88, 0.44], neon_glow));
    let neon_amber = to_u8_emissive(lerp3([0.88, 0.56, 0.26], [1.0, 0.66, 0.22], neon_glow));
    let neon_teal = to_u8_emissive(lerp3([0.48, 0.75, 0.78], [0.30, 0.94, 0.90], neon_glow));
    let beacon_red = to_u8_emissive([1.0, 0.24, 0.16]);

    let mut add_tower_band = |bearing: f32,
                              r: f32,
                              e0: f32,
                              e1: f32,
                              hw0: f32,
                              hw1: f32,
                              c_bot: [u8; 4],
                              c_top: [u8; 4]| {
        push_quad(
            &mut verts,
            &mut indices,
            horiz_pt(bearing - hw0, e0, r),
            horiz_pt(bearing + hw0, e0, r),
            horiz_pt(bearing + hw1, e1, r),
            horiz_pt(bearing - hw1, e1, r),
            c_bot,
            c_bot,
            c_top,
            c_top,
        );
    };

    let strip_buildings: [(f32, f32, f32, [u8; 4]); 6] = [
        (-5.2, 0.62, 3.0, neon_amber), // Ultra-Luxe wing
        (-3.6, 0.75, 4.3, neon_gold),  // Ultra-Luxe main tower
        (-2.0, 0.58, 3.8, neon_amber), // Gomorrah West
        (2.1, 0.82, 4.7, neon_teal),   // The Tops wide neon marquee tower
        (3.8, 0.62, 3.6, neon_gold),   // Vault 21 / High Roller
        (5.3, 0.54, 2.7, neon_amber),  // Freeside edge tower
    ];
    let c_tbase = to_u8(lerp3(tower_dark, near_base_col, 0.35));
    let c_ttop = to_u8(tower_lit);
    for (off, hw, h_deg, accent) in strip_buildings {
        let b = lucky38_bearing_deg + off;
        add_tower_band(b, r_strip, -0.3, h_deg, hw, hw * 0.92, c_tbase, c_ttop);
        let band_h = 0.26;
        add_tower_band(
            b,
            r_strip - 20.0,
            h_deg * 0.76,
            h_deg * 0.76 + band_h,
            hw * 0.82,
            hw * 0.82,
            accent,
            accent,
        );
        add_tower_band(
            b,
            r_strip - 20.0,
            h_deg * 0.48,
            h_deg * 0.48 + band_h * 0.8,
            hw * 0.76,
            hw * 0.76,
            neon_gold,
            neon_gold,
        );
    }

    // 5. THE ICONIC LUCKY 38 CASINO TOWER (dead-center at `lucky38_bearing_deg`)
    let r_l38 = 11500.0f32;
    let b0 = lucky38_bearing_deg;
    let c_l38_bot = to_u8(lerp3(tower_dark, near_base_col, 0.22));
    let c_l38_mid = to_u8(lerp3(tower_dark, [0.46, 0.34, 0.32], 0.40));
    let c_l38_rim = to_u8(lerp3(
        [0.38, 0.30, 0.32],
        env.sun_color,
        0.28 * sunset_warmth + 0.10,
    ));

    // Base podium & flared concrete shaft
    add_tower_band(b0, r_l38, -0.35, 1.8, 1.05, 0.62, c_l38_bot, c_l38_mid);
    add_tower_band(b0, r_l38, 1.8, 6.7, 0.56, 0.36, c_l38_mid, c_l38_rim);
    // Glowing vertical elevator/neon spine up the Lucky 38 shaft
    add_tower_band(b0, r_l38 - 18.0, 1.4, 6.5, 0.09, 0.07, neon_amber, neon_gold);
    // Cantilevered lower under-bowl of the Lucky 38 flying-saucer deck
    add_tower_band(b0, r_l38 - 8.0, 6.7, 7.35, 0.44, 1.45, c_l38_mid, c_l38_rim);
    // Iconic glowing 360° golden saucer cocktail-lounge window band
    add_tower_band(b0, r_l38 - 22.0, 7.35, 7.82, 1.48, 1.50, neon_gold, neon_gold);
    // Upper saucer cap & penthouse rotunda
    add_tower_band(b0, r_l38 - 8.0, 7.82, 8.35, 1.44, 0.72, c_l38_rim, c_l38_mid);
    add_tower_band(b0, r_l38 - 8.0, 8.35, 9.25, 0.66, 0.54, c_l38_mid, c_l38_rim);
    // Penthouse warm amber crown windows
    add_tower_band(b0, r_l38 - 22.0, 8.55, 8.92, 0.56, 0.52, neon_amber, neon_gold);
    // Slender broadcast antenna spire rising high into the Mojave sunset sky
    add_tower_band(b0, r_l38 - 8.0, 9.25, 11.45, 0.16, 0.04, c_l38_rim, neon_gold);
    // Glowing warm crimson-amber aviation beacon diamond at the spire tip
    add_tower_band(b0, r_l38 - 26.0, 11.35, 11.68, 0.14, 0.24, beacon_red, neon_gold);
    add_tower_band(b0, r_l38 - 26.0, 11.68, 12.00, 0.24, 0.04, neon_gold, beacon_red);

    (verts, indices)
}

/// Pure CPU geometry builder for the single-draw-call `draw_world_vfx` pass
/// (thin golden-amber tracers, impact sparks, crimson blood hit bursts, flying dynamite & explosions).
pub fn build_world_vfx_vertices(
    cam_pos: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    vfx: &WorldVfxFrame,
) -> Vec<Vertex> {
    let mut verts: Vec<Vertex> = Vec::with_capacity(512);
    let push_grad_quad = |verts: &mut Vec<Vertex>,
                          p0: Vec3,
                          p1: Vec3,
                          p2: Vec3,
                          p3: Vec3,
                          c_start: [u8; 4],
                          c_end: [u8; 4]| {
        let v = |p: Vec3, c: [u8; 4]| Vertex {
            pos: p.to_array(),
            normal: [0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: c,
        };
        verts.extend_from_slice(&[
            v(p0, c_start),
            v(p1, c_start),
            v(p2, c_end),
            v(p0, c_start),
            v(p2, c_end),
            v(p3, c_end),
        ]);
    };
    let push_octa = |verts: &mut Vec<Vertex>, center: Vec3, r: f32, col: [u8; 4]| {
        let top = center.add(Vec3::new(0.0, 0.0, r));
        let bot = center.add(Vec3::new(0.0, 0.0, -r));
        let ring = [
            center.add(Vec3::new(r, 0.0, 0.0)),
            center.add(Vec3::new(0.0, r, 0.0)),
            center.add(Vec3::new(-r, 0.0, 0.0)),
            center.add(Vec3::new(0.0, -r, 0.0)),
        ];
        let mk = |p: Vec3| Vertex {
            pos: p.to_array(),
            normal: [0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: col,
        };
        for k in 0..4 {
            let a = ring[k];
            let b = ring[(k + 1) % 4];
            verts.extend_from_slice(&[mk(top), mk(a), mk(b)]);
            verts.extend_from_slice(&[mk(bot), mk(b), mk(a)]);
        }
    };
    let push_radial_glow = |verts: &mut Vec<Vertex>,
                            center: Vec3,
                            radius: f32,
                            segs: usize,
                            center_col: [u8; 4],
                            edge_col: [u8; 4],
                            right: Vec3,
                            up: Vec3| {
        let vc = Vertex {
            pos: center.to_array(),
            normal: [0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: center_col,
        };
        for k in 0..segs {
            let a0 = (k as f32 / segs as f32) * std::f32::consts::TAU;
            let a1 = ((k + 1) as f32 / segs as f32) * std::f32::consts::TAU;
            let p0 = center
                .add(right.scale(a0.cos() * radius))
                .add(up.scale(a0.sin() * radius));
            let p1 = center
                .add(right.scale(a1.cos() * radius))
                .add(up.scale(a1.sin() * radius));
            let v0 = Vertex {
                pos: p0.to_array(),
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                color: edge_col,
            };
            let v1 = Vertex {
                pos: p1.to_array(),
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                color: edge_col,
            };
            verts.extend_from_slice(&[vc, v0, v1]);
        }
    };

    // 1. Crisp thin golden-amber gunfire tracers (width ~2.5u) + compact muzzle flash
    for tr in &vfx.tracers {
        let a_f = tr.alpha.clamp(0.0, 1.0);
        let a = (a_f * 245.0) as u8;
        if a < 4 {
            continue;
        }
        let dir = tr.end.sub(tr.start);
        let len = dir.length();
        if len < 1.0 {
            continue;
        }
        let fwd = dir.scale(1.0 / len);
        let to_cam = cam_pos.sub(tr.start.add(tr.end).scale(0.5)).normalize_or_z();
        let side = fwd.cross(to_cam).normalize_or_z();

        let r_col = (tr.color[0].clamp(0.0, 1.0) * 255.0) as u8;
        let g_col = (tr.color[1].clamp(0.0, 1.0) * 220.0) as u8;
        let b_col = (tr.color[2].clamp(0.0, 1.0) * 140.0) as u8;

        // Tapered leading bullet streak (eliminates giant thick white bars)
        let bolt_start = if len > 180.0 {
            let tail_frac = (1.0 - a_f) * 0.45;
            tr.start.add(fwd.scale(len * tail_frac))
        } else {
            tr.start
        };
        let half_w = 1.25;
        let tail_col = [r_col, g_col, b_col, (a as f32 * 0.16) as u8];
        let head_col = [r_col, g_col, b_col, (a as f32 * 0.90) as u8];
        push_grad_quad(
            &mut verts,
            bolt_start.sub(side.scale(half_w * 0.65)),
            bolt_start.add(side.scale(half_w * 0.65)),
            tr.end.add(side.scale(half_w)),
            tr.end.sub(side.scale(half_w)),
            tail_col,
            head_col,
        );
        // Razor-thin hot golden-white core (~1.0u wide)
        let c_hw = 0.50;
        let core_tail = [255, 224, 125, (a as f32 * 0.22) as u8];
        let core_head = [255, 248, 205, a];
        push_grad_quad(
            &mut verts,
            bolt_start.sub(side.scale(c_hw * 0.55)),
            bolt_start.add(side.scale(c_hw * 0.55)),
            tr.end.add(side.scale(c_hw)),
            tr.end.sub(side.scale(c_hw)),
            core_tail,
            core_head,
        );
        // Compact feathered radial muzzle flash at origin (only for distant/mid-range gun barrels)
        let cam_to_muzzle = tr.start.sub(cam_pos).length();
        if a_f > 0.30 && cam_to_muzzle > 55.0 {
            let mr = 9.0 * a_f;
            let ma = (a_f * 205.0) as u8;
            push_radial_glow(
                &mut verts,
                tr.start,
                mr,
                10,
                [255, 205, 85, ma],
                [255, 110, 18, 0],
                cam_right,
                cam_up,
            );
            push_radial_glow(
                &mut verts,
                tr.start,
                mr * 0.40,
                8,
                [255, 248, 215, ma],
                [255, 190, 58, 0],
                cam_right,
                cam_up,
            );
        }
    }

    // 2. Impact sparks (wall/ground/bottle ricochet) & crimson blood hit bursts
    for imp in &vfx.impacts {
        let a = imp.alpha.clamp(0.0, 1.0);
        if a < 0.02 {
            continue;
        }
        let p = imp.progress.clamp(0.0, 1.0);
        match imp.kind {
            ImpactKind::Spark => {
                let core_r = (9.5 + p * 8.0) * (1.0 - p * 0.45);
                push_radial_glow(
                    &mut verts,
                    imp.pos,
                    core_r,
                    10,
                    [255, 242, 165, (a * 245.0) as u8],
                    [255, 125, 22, 0],
                    cam_right,
                    cam_up,
                );
                let bias = imp
                    .normal
                    .normalize_or_z()
                    .scale(0.55)
                    .add(Vec3::new(0.0, 0.0, 0.30));
                for sk in 0..8usize {
                    let ang = (sk as f32 / 8.0) * std::f32::consts::TAU + 0.37;
                    let ca = ang.cos();
                    let sa = ang.sin();
                    let dir_v = cam_right
                        .scale(ca)
                        .add(cam_up.scale(sa))
                        .add(bias)
                        .normalize_or_z();
                    let perp_v = dir_v
                        .cross(cam_pos.sub(imp.pos).normalize_or_z())
                        .normalize_or_z();
                    let inner_d = 3.0 + p * (10.0 + (sk % 3) as f32 * 5.0);
                    let outer_d = inner_d + (14.0 + (sk % 4) as f32 * 5.5) * (1.0 - p * 0.35);
                    let p_in = imp.pos.add(dir_v.scale(inner_d));
                    let p_out = imp.pos.add(dir_v.scale(outer_d));
                    let hw = 1.35 * (1.0 - p * 0.35);
                    let c_hot = [255, 232, 118, (a * 245.0) as u8];
                    let c_tip = [255, 112, 18, 0];
                    let mk = |pt: Vec3, col: [u8; 4]| Vertex {
                        pos: pt.to_array(),
                        normal: [0.0, 0.0, 1.0],
                        uv: [0.5, 0.5],
                        color: col,
                    };
                    verts.extend_from_slice(&[
                        mk(p_in.sub(perp_v.scale(hw)), c_hot),
                        mk(p_in.add(perp_v.scale(hw)), c_hot),
                        mk(p_out, c_tip),
                    ]);
                }
            }
            ImpactKind::Blood => {
                let base_r = 14.0 + p * 22.0;
                let puff_offsets = [
                    Vec3::ZERO,
                    cam_right.scale(base_r * 0.46).add(cam_up.scale(base_r * 0.28)),
                    cam_right.scale(-base_r * 0.42).add(cam_up.scale(-base_r * 0.18)),
                ];
                for (pi, off) in puff_offsets.iter().enumerate() {
                    let r = base_r * if pi == 0 { 1.10 } else { 0.82 };
                    let ca = (a * if pi == 0 { 242.0 } else { 205.0 }) as u8;
                    push_radial_glow(
                        &mut verts,
                        imp.pos.add(*off),
                        r,
                        10,
                        [188, 16, 16, ca],
                        [112, 6, 6, 0],
                        cam_right,
                        cam_up,
                    );
                }
                for dk in 0..8usize {
                    let ang = (dk as f32 / 8.0) * std::f32::consts::TAU + 0.51;
                    let spread = 15.0 + p * (26.0 + (dk % 3) as f32 * 9.0);
                    let drop_pos = imp
                        .pos
                        .add(cam_right.scale(ang.cos() * spread))
                        .add(cam_up.scale(ang.sin() * spread * 0.85 - p * p * 12.0));
                    let dr = (4.0 + (dk % 2) as f32 * 1.4) * (1.0 - p * 0.35);
                    push_radial_glow(
                        &mut verts,
                        drop_pos,
                        dr,
                        6,
                        [165, 12, 12, (a * 245.0) as u8],
                        [98, 5, 5, 0],
                        cam_right,
                        cam_up,
                    );
                }
            }
            ImpactKind::Dust => {
                let base_r = 9.0 + p * 24.0;
                let lift = imp.normal.normalize_or_z().scale(p * 12.0);
                push_radial_glow(
                    &mut verts,
                    imp.pos.add(lift),
                    base_r,
                    10,
                    [198, 174, 138, (a * 145.0) as u8],
                    [142, 120, 88, 0],
                    cam_right,
                    cam_up,
                );
                for dk in 0..4usize {
                    let ang = (dk as f32 / 4.0) * std::f32::consts::TAU + 0.4;
                    let off = cam_right
                        .scale(ang.cos() * base_r * 0.45)
                        .add(cam_up.scale(ang.sin() * base_r * 0.30));
                    push_radial_glow(
                        &mut verts,
                        imp.pos.add(lift).add(off),
                        base_r * 0.62,
                        8,
                        [178, 152, 118, (a * 110.0) as u8],
                        [124, 102, 74, 0],
                        cam_right,
                        cam_up,
                    );
                }
            }
        }
    }

    // 3. Flying/tumbling thrown explosives + armed proximity mines
    for d in &vfx.dynamites {
        let mk = |pt: Vec3, col: [u8; 4]| Vertex {
            pos: pt.to_array(),
            normal: [0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: col,
        };
        if d.is_mine {
            // Flat metallic proximity mine disc + blinking armed LED beacon
            let segs = 10usize;
            let rad = 9.5f32;
            let h = 2.6f32;
            let body_col = [92, 98, 86, 250];
            let rim_col = [58, 62, 54, 250];
            for k in 0..segs {
                let a0 = (k as f32 / segs as f32) * std::f32::consts::TAU;
                let a1 = ((k + 1) as f32 / segs as f32) * std::f32::consts::TAU;
                let top = d.pos.add(Vec3::new(0.0, 0.0, h));
                let p0 = d.pos.add(Vec3::new(a0.cos() * rad, a0.sin() * rad, h * 0.4));
                let p1 = d.pos.add(Vec3::new(a1.cos() * rad, a1.sin() * rad, h * 0.4));
                verts.extend_from_slice(&[mk(top, body_col), mk(p0, rim_col), mk(p1, rim_col)]);
            }
            if d.armed || d.beep_flash > 0.05 {
                let glow_r = 7.5 + d.beep_flash.clamp(0.0, 1.0) * 14.0;
                let led_a = (150.0 + d.beep_flash.clamp(0.0, 1.0) * 105.0) as u8;
                push_radial_glow(
                    &mut verts,
                    d.pos.add(Vec3::new(0.0, 0.0, h + 2.5)),
                    glow_r,
                    10,
                    [255, 62, 42, led_a],
                    [220, 18, 12, 0],
                    cam_right,
                    cam_up,
                );
            }
        } else {
            // 3D tumbling stick/grenade capsule oriented by `rot_euler` + fuse spark at tip
            let rot = Mat3::from_refr_euler(d.rot_euler.x, d.rot_euler.y, d.rot_euler.z);
            let axis = rot.mul_vec3(Vec3::new(0.0, 0.0, 1.0)).normalize_or_z();
            let side_a = rot.mul_vec3(Vec3::X).normalize_or_z();
            let half_l = 9.0f32;
            let rad = 3.2f32;
            let tip_pos = d.pos.add(axis.scale(half_l));
            let base_pos = d.pos.sub(axis.scale(half_l));
            let c_body = [225, 48, 30, 248];
            let c_band = [245, 195, 78, 248];
            let perp = side_a.scale(rad);
            verts.extend_from_slice(&[
                mk(base_pos.sub(perp), c_body),
                mk(base_pos.add(perp), c_body),
                mk(tip_pos.add(perp), c_band),
                mk(base_pos.sub(perp), c_body),
                mk(tip_pos.add(perp), c_band),
                mk(tip_pos.sub(perp), c_band),
            ]);
            push_octa(&mut verts, d.pos, 4.5, c_body);
            let spark_r = 12.0 + (d.fuse_frac * 24.0).sin().abs() * 8.0;
            push_radial_glow(
                &mut verts,
                tip_pos.add(axis.scale(3.0)),
                spark_r,
                10,
                [255, 245, 165, 245],
                [255, 130, 25, 0],
                cam_right,
                cam_up,
            );
        }
    }

    // 4. Expanding 3D Dynamite fireballs (feathered radial flame clouds + hot core + flying embers + shockwave ring)
    for exp in &vfx.explosions {
        let a = exp.alpha.clamp(0.0, 1.0);
        if a < 0.02 {
            continue;
        }
        let r_outer = (exp.radius * 0.72).max(38.0);
        let r_mid = r_outer * 0.68;
        let r_core = r_outer * 0.40;
        let center = exp.pos.add(Vec3::new(0.0, 0.0, r_outer * 0.34));

        let ring_r = exp.radius * (0.48 + 0.55 * exp.progress.clamp(0.0, 1.0));
        let ring_w = 28.0;
        let segs = 16usize;
        for k in 0..segs {
            let a0 = (k as f32 / segs as f32) * std::f32::consts::TAU;
            let a1 = ((k + 1) as f32 / segs as f32) * std::f32::consts::TAU;
            let in_r = (ring_r - ring_w).max(8.0);
            let p0 = exp.pos.add(Vec3::new(a0.cos() * in_r, a0.sin() * in_r, 6.0));
            let p1 = exp.pos.add(Vec3::new(a0.cos() * ring_r, a0.sin() * ring_r, 6.0));
            let p2 = exp.pos.add(Vec3::new(a1.cos() * ring_r, a1.sin() * ring_r, 6.0));
            let p3 = exp.pos.add(Vec3::new(a1.cos() * in_r, a1.sin() * in_r, 6.0));
            let mk = |pt: Vec3, col: [u8; 4]| Vertex {
                pos: pt.to_array(),
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                color: col,
            };
            let c_in = [255, 130, 28, (a * 145.0) as u8];
            let c_out = [220, 55, 10, 0];
            verts.extend_from_slice(&[
                mk(p0, c_in),
                mk(p1, c_out),
                mk(p2, c_out),
                mk(p0, c_in),
                mk(p2, c_out),
                mk(p3, c_in),
            ]);
        }

        push_radial_glow(
            &mut verts,
            center,
            r_outer * 1.38,
            18,
            [255, 72, 12, (a * 165.0) as u8],
            [190, 22, 0, 0],
            cam_right,
            cam_up,
        );
        let lobes = [
            (Vec3::new(0.0, 0.0, r_core * 0.65), r_mid * 0.95, [255, 118, 18, (a * 195.0) as u8]),
            (cam_right.scale(r_core * 0.72).add(Vec3::new(0.0, 0.0, r_core * 0.18)), r_mid * 0.85, [255, 102, 15, (a * 185.0) as u8]),
            (cam_right.scale(-r_core * 0.68).add(Vec3::new(0.0, 0.0, r_core * 0.25)), r_mid * 0.88, [255, 110, 18, (a * 185.0) as u8]),
            (cam_right.scale(r_core * 0.35).add(Vec3::new(0.0, 0.0, -r_core * 0.35)), r_mid * 0.78, [255, 148, 28, (a * 190.0) as u8]),
            (cam_right.scale(-r_core * 0.38).add(Vec3::new(0.0, 0.0, -r_core * 0.28)), r_mid * 0.76, [255, 142, 24, (a * 190.0) as u8]),
        ];
        for (off, rad, c_col) in lobes {
            push_radial_glow(
                &mut verts,
                center.add(off),
                rad,
                14,
                c_col,
                [230, 40, 4, 0],
                cam_right,
                cam_up,
            );
        }
        push_radial_glow(
            &mut verts,
            center,
            r_core * 1.15,
            14,
            [255, 252, 220, (a * 245.0) as u8],
            [255, 185, 42, 0],
            cam_right,
            cam_up,
        );
        for sk in 0..12usize {
            let ang = (sk as f32 / 12.0) * std::f32::consts::TAU + 0.23;
            let ca = ang.cos();
            let sa = ang.sin();
            let dir_v = cam_right.scale(ca).add(cam_up.scale(sa * 0.88 + 0.22));
            let perp_v = cam_right.scale(-sa).add(cam_up.scale(ca));
            let inner_d = r_core * (0.75 + (sk % 3) as f32 * 0.25);
            let outer_d = r_outer * (1.15 + (sk % 4) as f32 * 0.18);
            let p_in = center.add(dir_v.scale(inner_d));
            let p_out = center.add(dir_v.scale(outer_d));
            let hw = 2.6;
            let mk = |pt: Vec3, col: [u8; 4]| Vertex {
                pos: pt.to_array(),
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                color: col,
            };
            let c_hot = [255, 235, 125, (a * 225.0) as u8];
            let c_tip = [255, 85, 15, 0];
            verts.extend_from_slice(&[
                mk(p_in.sub(perp_v.scale(hw)), c_hot),
                mk(p_in.add(perp_v.scale(hw)), c_hot),
                mk(p_out, c_tip),
            ]);
        }
        // Crisp 3D tumbling debris shards & ballistic spark arcs (zero shader changes).
        let t_p = exp.progress.clamp(0.0, 1.0);
        for dk in 0..18usize {
            let kf = dk as f32;
            let az = (kf * 2.399963) + 0.17;
            let elev = 0.28 + ((dk % 5) as f32) * 0.18;
            let spd = (exp.radius * 1.15) * (0.65 + ((dk * 7) % 5) as f32 * 0.16);
            let dir3 = Vec3::new(az.cos() * elev.cos(), az.sin() * elev.cos(), elev.sin());
            let disp = dir3
                .scale(spd * t_p)
                .add(Vec3::new(0.0, 0.0, -240.0 * t_p * t_p));
            let shard_p = center.add(disp);
            let sz = (5.5 + (dk % 3) as f32 * 2.8) * (1.0 - t_p * 0.55);
            let spin = kf * 1.7 + t_p * 14.0;
            let u_axis = cam_right.scale(spin.cos()).add(cam_up.scale(spin.sin()));
            let v_axis = cam_right.scale(-spin.sin()).add(cam_up.scale(spin.cos()));
            let is_spark = dk % 2 == 0;
            let col = if is_spark {
                [255, 224, 112, (a * 235.0) as u8]
            } else {
                [88, 66, 48, (a * 215.0) as u8]
            };
            let mk = |pt: Vec3, c: [u8; 4]| Vertex {
                pos: pt.to_array(),
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
                color: c,
            };
            if is_spark {
                let tail = shard_p.sub(dir3.scale(sz * 3.2));
                verts.extend_from_slice(&[
                    mk(shard_p.add(v_axis.scale(sz * 0.28)), col),
                    mk(shard_p.sub(v_axis.scale(sz * 0.28)), col),
                    mk(tail, [255, 110, 20, 0]),
                ]);
            } else {
                verts.extend_from_slice(&[
                    mk(shard_p.add(u_axis.scale(sz)), col),
                    mk(shard_p.add(v_axis.scale(sz * 0.72)), col),
                    mk(shard_p.sub(u_axis.scale(sz * 0.85)), [52, 38, 28, (a * 180.0) as u8]),
                ]);
            }
        }
    }

    verts
}

pub struct RenderParams<'a> {
    pub time_sec: f32,
    pub hour: f32,
    pub draw_dist_scale: f32,
    pub render_scale: f32,
    pub actor_poses: &'a [ActorRenderPose],
    /// Optional per-actor `EFSH` membrane/rim glow overlays aligned 1:1 with `scene.actors`.
    pub actor_efsh: &'a [EfshDrawOverlay],
    /// Optional 3rd-person player `EFSH` overlay.
    pub player_efsh: Option<EfshDrawOverlay>,
    pub hidden_refs: &'a HashSet<u32>,
    /// Per-door open progress (`0.0` = closed .. `1.0` = open), 1:1 indexed with `scene.swing_doors`.
    pub swing_door_progress: &'a [f32],
    pub viewmodel: ViewmodelAnim,
    pub vfx: Option<&'a WorldVfxFrame>,
    pub hud: Option<&'a HudState>,
    pub weather_env: Option<MojaveEnvironment>,
    /// Optional Desktop `POSTFX` + bloom parameters (derived from `IMGS`/`IMAD`).
    pub post_fx: Option<PostFxParams>,
    /// Wrist-anchored Pip-Boy 3000 soft green-amber point light toggle.
    pub pipboy_light_on: bool,
    /// Dynamic 3D physics props (bouncing gore gibs & brass shell casings) drawn via existing shaders.
    pub dynamic_props: &'a [DynamicPropDraw],
}

/// Pure distance check against an AABB; returns `true` when the batch should be distance-culled.
#[inline]
pub fn should_distance_cull(
    cam_pos: Vec3,
    aabb: &Aabb,
    max_draw_dist: f32,
    dist_scale: f32,
) -> bool {
    if max_draw_dist <= 0.0 || dist_scale <= 0.0 {
        return false;
    }
    let dx = (aabb.min.x - cam_pos.x).max(0.0).max(cam_pos.x - aabb.max.x);
    let dy = (aabb.min.y - cam_pos.y).max(0.0).max(cam_pos.y - aabb.max.y);
    let dz = (aabb.min.z - cam_pos.z).max(0.0).max(cam_pos.z - aabb.max.z);
    let dist_sq = dx * dx + dy * dy + dz * dz;
    let limit = max_draw_dist * dist_scale;
    dist_sq > limit * limit
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuMemoryStats {
    pub texture_count: usize,
    pub compact_rgb565_count: usize,
    pub rgba8_count: usize,
    pub etc2_rgb8_count: usize,
    pub etc2_rgba8_count: usize,
    pub missing_textures: usize,
    pub texture_vram_bytes: usize,
    /// Exact handheld OpenGL ES 3.0 ETC2 VRAM bytes for ETC2-sourced textures (0.5 B/px RGB8,
    /// 1.0 B/px RGBA8 EAC, including full mip chain).
    pub etc2_vram_bytes: usize,
    pub geometry_vram_bytes: usize,
}

impl GpuMemoryStats {
    pub fn total_vram_bytes(&self) -> usize {
        self.texture_vram_bytes + self.geometry_vram_bytes
    }

    pub fn total_vram_mib(&self) -> f64 {
        self.total_vram_bytes() as f64 / (1024.0 * 1024.0)
    }

    pub fn texture_vram_mib(&self) -> f64 {
        self.texture_vram_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn etc2_vram_mib(&self) -> f64 {
        self.etc2_vram_bytes as f64 / (1024.0 * 1024.0)
    }
}

mod motion;

struct GpuBatch {
    visibility_ref: u32,
    motion: Option<Box<motion::AnimatedBatch>>,
    vbo: BufferId,
    ebo: BufferId,
    /// Optional immutable unskinned bind-space vertex stream (`slot 0`) for GPU hardware skinning.
    skin_src_vbo: BufferId,
    /// Optional immutable 8 B/vert `[u8; 4] bone_indices + [u8; 4] bone_weights` (`slot 1`).
    skin_weights_vbo: BufferId,
    vertex_count: usize,
    index_count: u32,
    texture: TextureId,
    normal_texture: TextureId,
    glow_texture: TextureId,
    has_normal_map: bool,
    has_glow_map: bool,
    has_env_mask: bool,
    is_skin: bool,
    emissive_color: [f32; 3],
    spec_strength: f32,
    glossiness: f32,
    env_scale: f32,
    alpha_mode: AlphaMode,
    double_sided: bool,
    unlit: bool,
    aabb: Aabb,
    max_draw_dist: f32,
}

struct GpuActorGroup {
    transform: Transform,
    aabb: Aabb,
    phase: f32,
    batches: Vec<GpuBatch>,
    /// Active per-batch GPU hardware skinning bone palettes (`Some` => draw via GPU-skinned pipeline).
    bone_palettes: Vec<Option<SkinBonesUniforms>>,
    /// True when CPU-skinned vertices were uploaded for this frame (e.g. lip-sync morph or > 96 bones).
    use_cpu_skin: bool,
}

struct GpuWorldItem {
    form_id: u32,
    aabb: Aabb,
    batches: Vec<GpuBatch>,
}

struct GpuSwingDoorPart {
    parent_xform: Transform,
    closed_local: Transform,
    open_local: Transform,
    batches: Vec<GpuBatch>,
}

struct GpuSwingDoor {
    base_xform: Transform,
    aabb: Aabb,
    parts: Vec<GpuSwingDoorPart>,
}

struct GpuViewmodel {
    model_path: String,
    batches: Vec<GpuBatch>,
    local_center: Vec3,
    norm_scale: f32,
    /// Rotation aligning the NIF weapon barrel to +Y (camera forward) and top to +Z (camera up).
    align_rot: Mat3,
    /// Optional iron-sight alignment anchor (`##SightingNode`) in raw local weapon space.
    sighting_node: Option<Vec3>,
    /// Optional muzzle/projectile anchor (`ProjectileNode`) in raw local weapon space.
    projectile_node: Option<Vec3>,
    /// Optional brass shell ejection anchor (`ShellCasingNode`) in raw local weapon space.
    shell_casing_node: Option<Vec3>,
}

struct GpuGrassPatch {
    batches: Vec<GpuBatch>,
    wave_period: f32,
    all_instances: Vec<GrassInstance>,
    inst_vbo: BufferId,
    uploaded_count: u32,
}

#[derive(Clone, Copy)]
struct GpuDecalDraw {
    texture: TextureId,
    first_vertex: u32,
    vertex_count: u32,
}

#[derive(Clone, Copy)]
struct GpuParticleDraw {
    inst_vbo: BufferId,
    texture: TextureId,
    has_tex: bool,
    instance_count: u32,
    additive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TexStorageKind {
    Rgb565,
    Rgba8,
    Etc2Rgb8,
    Etc2Rgba8,
    Missing,
}

/// Specification for a full-screen Fallout artwork backdrop rendered behind front-end menus,
/// opening story slides, and loading screens.
#[derive(Clone, Debug)]
pub struct BackdropSpec<'a> {
    pub tex_path: &'a str,
    pub pan_phase: f32,
    pub darken_alpha: f32,
}

/// Compute cover-crop UV scale & offset with subtle Ken Burns zoom (`1.00..1.05`) and safe pan
/// clamped strictly within `[0, 1]` so 16:9 Fallout artwork is never squashed on 4:3 displays.
pub fn compute_backdrop_uv_rect(
    tex_w: u32,
    tex_h: u32,
    view_w: i32,
    view_h: i32,
    pan_phase: f32,
) -> ([f32; 2], [f32; 2]) {
    let tw = tex_w.max(1) as f32;
    let th = tex_h.max(1) as f32;
    // Bethesda FNV widescreen UI textures (main_background.dds, loading_*.dds) are authored at
    // 16:9 and packed into 1024x512 (2:1) power-of-two DDS surfaces.
    let tex_aspect = if tex_w >= 512 && tex_w == tex_h.saturating_mul(2) {
        16.0 / 9.0
    } else {
        tw / th
    };
    let view_aspect = (view_w.max(1) as f32) / (view_h.max(1) as f32);

    let (base_sx, base_sy) = if tex_aspect > view_aspect {
        ((view_aspect / tex_aspect).clamp(0.1, 1.0), 1.0)
    } else {
        (1.0, (tex_aspect / view_aspect).clamp(0.1, 1.0))
    };

    // Subtle slow Ken Burns zoom (1.00 .. 1.05) + gentle drift strictly inside bounds
    let zoom = 1.0 + 0.05 * (0.5 - 0.5 * (pan_phase * 0.28).cos());
    let sx = (base_sx / zoom).clamp(0.05, 1.0);
    let sy = (base_sy / zoom).clamp(0.05, 1.0);
    let max_pan_x = ((1.0 - sx) * 0.5).max(0.0);
    let max_pan_y = ((1.0 - sy) * 0.5).max(0.0);
    let pan_x = (pan_phase * 0.19).sin() * max_pan_x * 0.45;
    let pan_y = (pan_phase * 0.14).cos() * max_pan_y * 0.45;
    let ox = (0.5 - sx * 0.5 + pan_x).clamp(0.0, (1.0 - sx).max(0.0));
    let oy = (0.5 - sy * 0.5 + pan_y).clamp(0.0, (1.0 - sy).max(0.0));
    ([sx, sy], [ox, oy])
}

/// A script-addressable static surface owns at most one replacement texture.
/// Its original diffuse remains in the shared scene cache.
struct ScriptSurface {
    target: TextureTarget,
    batch: usize,
    original: TextureId,
    requested: Option<String>,
    replacement: Option<CachedTexture>,
}

struct CachedTexture {
    id: TextureId,
    width: u32,
    height: u32,
    bytes: usize,
    etc2_bytes: usize,
    last_used_gen: u64,
    kind: TexStorageKind,
}

enum DecodedTexPayload {
    Rgb565 {
        width: u32,
        height: u32,
        pixels: Vec<u16>,
        vram_bytes: usize,
    },
    Rgba8 {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        vram_bytes: usize,
    },
    Etc2Compressed(EncodedEtc2Texture),
    Etc2DecodedMips {
        format: Etc2Format,
        etc2_bytes: usize,
        vram_bytes: usize,
        mips: Vec<(u32, u32, Vec<u8>)>,
    },
}

struct ScaleTarget {
    rt: RenderTargetId,
    width: i32,
    height: i32,
}

#[derive(Clone, Copy)]
struct PostFxRts {
    scene_rt: RenderTargetId,
    bloom_a_rt: RenderTargetId,
    bloom_b_rt: RenderTargetId,
    ssao_depth_rt: RenderTargetId,
    ssao_a_rt: RenderTargetId,
    ssao_b_rt: RenderTargetId,
    bloom_w: i32,
    bloom_h: i32,
    ssao_w: i32,
    ssao_h: i32,
}

struct PostFxTargets {
    scene_rt: RenderTargetId,
    bloom_a_rt: RenderTargetId,
    bloom_b_rt: RenderTargetId,
    ssao_depth_rt: RenderTargetId,
    ssao_a_rt: RenderTargetId,
    ssao_b_rt: RenderTargetId,
    scene_w: i32,
    scene_h: i32,
    bloom_w: i32,
    bloom_h: i32,
    ssao_w: i32,
    ssao_h: i32,
}

impl PostFxTargets {
    fn rts(&self) -> PostFxRts {
        PostFxRts {
            scene_rt: self.scene_rt,
            bloom_a_rt: self.bloom_a_rt,
            bloom_b_rt: self.bloom_b_rt,
            ssao_depth_rt: self.ssao_depth_rt,
            ssao_a_rt: self.ssao_a_rt,
            ssao_b_rt: self.ssao_b_rt,
            bloom_w: self.bloom_w,
            bloom_h: self.bloom_h,
            ssao_w: self.ssao_w,
            ssao_h: self.ssao_h,
        }
    }
}

const SHADOW_MAP_RES: u32 = 2048;
const SSAO_MAX_DEPTH: f32 = 2400.0;

struct GpuWater {
    vbo: BufferId,
    vertex_count: u32,
}

struct GpuLodTile {
    vbo: BufferId,
    ebo: BufferId,
    index_count: u32,
    tex_key: Option<String>,
    model: Mat4,
    aabb: Aabb,
    geom_bytes: usize,
    triangle_count: usize,
    is_terrain: bool,
}

struct GpuLodTexture {
    id: TextureId,
    bytes: usize,
}

#[derive(Clone, Copy)]
struct DesktopPipelines {
    shadow_opaque_sh: ShaderId,
    shadow_alpha_sh: ShaderId,
    shadow_skinned_sh: ShaderId,
    depth_prepass_static_sh: ShaderId,
    depth_prepass_skinned_sh: ShaderId,
    ssao_compute_sh: ShaderId,
    ssao_blur_sh: ShaderId,
    bloom_extract_sh: ShaderId,
    bloom_blur_sh: ShaderId,
    postfx_sh: ShaderId,
    shadow_opaque: PipelineId,
    shadow_alpha: PipelineId,
    shadow_skinned: PipelineId,
    depth_prepass_static: [PipelineId; 2],
    depth_prepass_skinned: [PipelineId; 2],
    ssao_compute: PipelineId,
    ssao_blur: PipelineId,
    bloom_extract: PipelineId,
    bloom_blur: PipelineId,
    postfx: PipelineId,
}

impl DesktopPipelines {
    fn create(
        gpu: &mut GfxDevice,
        world_layout: &[VertexBufferLayout<'_>],
        skinned_layout: &[VertexBufferLayout<'_>],
    ) -> Result<Self, String> {
        let shadow_opaque_sh = gpu.create_shader(&shader::SHADOW_OPAQUE)?;
        let shadow_alpha_sh = gpu.create_shader(&shader::SHADOW_ALPHA)?;
        let shadow_skinned_sh = gpu.create_shader(&shader::SHADOW_SKINNED_OPAQUE)?;
        let depth_prepass_static_sh = gpu.create_shader(&shader::DEPTH_PREPASS_STATIC)?;
        let depth_prepass_skinned_sh = gpu.create_shader(&shader::DEPTH_PREPASS_SKINNED)?;
        let ssao_compute_sh = gpu.create_shader(&shader::SSAO_COMPUTE)?;
        let ssao_blur_sh = gpu.create_shader(&shader::SSAO_BLUR)?;
        let bloom_extract_sh = gpu.create_shader(&shader::BLOOM_EXTRACT)?;
        let bloom_blur_sh = gpu.create_shader(&shader::BLOOM_BLUR)?;
        let postfx_sh = gpu.create_shader(&shader::POSTFX)?;

        let shadow_bias = Some(PolygonOffset {
            factor: 2.0,
            units: 4.0,
        });
        let shadow_opaque = gpu.create_pipeline(&PipelineDesc {
            shader: shadow_opaque_sh,
            vertex_buffers: world_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            polygon_offset: shadow_bias,
            has_depth_attachment: true,
            label: "shadow_opaque",
            ..Default::default()
        })?;
        let shadow_alpha = gpu.create_pipeline(&PipelineDesc {
            shader: shadow_alpha_sh,
            vertex_buffers: world_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            polygon_offset: shadow_bias,
            has_depth_attachment: true,
            label: "shadow_alpha",
            ..Default::default()
        })?;
        let shadow_skinned = gpu.create_pipeline(&PipelineDesc {
            shader: shadow_skinned_sh,
            vertex_buffers: skinned_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            polygon_offset: shadow_bias,
            has_depth_attachment: true,
            label: "shadow_skinned",
            ..Default::default()
        })?;
        let depth_prepass_static_single = gpu.create_pipeline(&PipelineDesc {
            shader: depth_prepass_static_sh,
            vertex_buffers: world_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::Back,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            has_depth_attachment: true,
            label: "depth_prepass_static",
            ..Default::default()
        })?;
        let depth_prepass_static_double = gpu.create_pipeline(&PipelineDesc {
            shader: depth_prepass_static_sh,
            vertex_buffers: world_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            has_depth_attachment: true,
            label: "depth_prepass_static_ds",
            ..Default::default()
        })?;
        let depth_prepass_skinned_single = gpu.create_pipeline(&PipelineDesc {
            shader: depth_prepass_skinned_sh,
            vertex_buffers: skinned_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::Back,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            has_depth_attachment: true,
            label: "depth_prepass_skinned",
            ..Default::default()
        })?;
        let depth_prepass_skinned_double = gpu.create_pipeline(&PipelineDesc {
            shader: depth_prepass_skinned_sh,
            vertex_buffers: skinned_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            has_depth_attachment: true,
            label: "depth_prepass_skinned_ds",
            ..Default::default()
        })?;
        let ssao_compute = gpu.create_pipeline(&PipelineDesc {
            shader: ssao_compute_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: false,
            label: "ssao_compute",
            ..Default::default()
        })?;
        let ssao_blur = gpu.create_pipeline(&PipelineDesc {
            shader: ssao_blur_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: false,
            label: "ssao_blur",
            ..Default::default()
        })?;
        let bloom_extract = gpu.create_pipeline(&PipelineDesc {
            shader: bloom_extract_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: false,
            label: "bloom_extract",
            ..Default::default()
        })?;
        let bloom_blur = gpu.create_pipeline(&PipelineDesc {
            shader: bloom_blur_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: false,
            label: "bloom_blur",
            ..Default::default()
        })?;
        let postfx = gpu.create_pipeline(&PipelineDesc {
            shader: postfx_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: true,
            label: "postfx",
            ..Default::default()
        })?;

        Ok(Self {
            shadow_opaque_sh,
            shadow_alpha_sh,
            shadow_skinned_sh,
            depth_prepass_static_sh,
            depth_prepass_skinned_sh,
            ssao_compute_sh,
            ssao_blur_sh,
            bloom_extract_sh,
            bloom_blur_sh,
            postfx_sh,
            shadow_opaque,
            shadow_alpha,
            shadow_skinned,
            depth_prepass_static: [depth_prepass_static_single, depth_prepass_static_double],
            depth_prepass_skinned: [depth_prepass_skinned_single, depth_prepass_skinned_double],
            ssao_compute,
            ssao_blur,
            bloom_extract,
            bloom_blur,
            postfx,
        })
    }

    fn destroy(&self, gpu: &mut GfxDevice) {
        for p in [
            self.shadow_opaque,
            self.shadow_alpha,
            self.shadow_skinned,
            self.depth_prepass_static[0],
            self.depth_prepass_static[1],
            self.depth_prepass_skinned[0],
            self.depth_prepass_skinned[1],
            self.ssao_compute,
            self.ssao_blur,
            self.bloom_extract,
            self.bloom_blur,
            self.postfx,
        ] {
            gpu.destroy_pipeline(p);
        }
        for s in [
            self.shadow_opaque_sh,
            self.shadow_alpha_sh,
            self.shadow_skinned_sh,
            self.depth_prepass_static_sh,
            self.depth_prepass_skinned_sh,
            self.ssao_compute_sh,
            self.ssao_blur_sh,
            self.bloom_extract_sh,
            self.bloom_blur_sh,
            self.postfx_sh,
        ] {
            gpu.destroy_shader(s);
        }
    }
}

#[derive(Clone, Copy)]
struct Pipelines {
    world_opaque_sh: ShaderId,
    world_alpha_sh: ShaderId,
    world_skinned_opaque_sh: ShaderId,
    world_skinned_alpha_sh: ShaderId,
    grass_sh: ShaderId,
    particle_alpha_sh: ShaderId,
    particle_additive_sh: ShaderId,
    sky_sh: ShaderId,
    water_sh: ShaderId,
    blit_sh: ShaderId,
    backdrop_sh: ShaderId,
    /// `[single_sided (CullMode::Back), double_sided (CullMode::None)]`
    opaque: [PipelineId; 2],
    splat: [PipelineId; 2],
    alpha_test: [PipelineId; 2],
    alpha_blend: [PipelineId; 2],
    additive: [PipelineId; 2],
    /// GPU hardware-skinned actor pipelines `[single_sided, double_sided]`
    skinned_opaque: [PipelineId; 2],
    skinned_alpha_test: [PipelineId; 2],
    skinned_alpha_blend: [PipelineId; 2],
    skinned_additive: [PipelineId; 2],
    /// Dedicated alpha-cutout instanced grass pipeline (never touches `WORLD_HANDHELD_OPAQUE`).
    grass: PipelineId,
    /// Persistent surface decals (`PolygonOffset(-2, -2)`, `LESS_READ`, `ALPHA`).
    decal: PipelineId,
    /// GPU-instanced camera-facing particle pipelines (`ALPHA` and `ADDITIVE`).
    particle_alpha: PipelineId,
    particle_additive: PipelineId,
    skyline: PipelineId,
    sky: PipelineId,
    water: PipelineId,
    blit: PipelineId,
    backdrop: PipelineId,
    /// Desktop-only shadow + bloom + post-FX pipelines (`None` on `RenderTier::Handheld`).
    desktop: Option<DesktopPipelines>,
}

impl Pipelines {
    fn create(gpu: &mut GfxDevice, tier: RenderTier) -> Result<Self, String> {
        let is_desktop = tier == RenderTier::Desktop;
        let (opaque_desc, alpha_desc, skin_opaque_desc, skin_alpha_desc) = if is_desktop {
            (
                &shader::WORLD_DESKTOP_OPAQUE,
                &shader::WORLD_DESKTOP_ALPHA,
                &shader::WORLD_DESKTOP_SKINNED_OPAQUE,
                &shader::WORLD_DESKTOP_SKINNED_ALPHA,
            )
        } else {
            (
                &shader::WORLD_HANDHELD_OPAQUE,
                &shader::WORLD_HANDHELD_ALPHA,
                &shader::WORLD_HANDHELD_SKINNED_OPAQUE,
                &shader::WORLD_HANDHELD_SKINNED_ALPHA,
            )
        };

        let world_opaque_sh = gpu.create_shader(opaque_desc)?;
        let world_alpha_sh = gpu.create_shader(alpha_desc)?;
        let world_skinned_opaque_sh = gpu.create_shader(skin_opaque_desc)?;
        let world_skinned_alpha_sh = gpu.create_shader(skin_alpha_desc)?;
        let grass_sh = gpu.create_shader(if is_desktop {
            &shader::GRASS_DESKTOP
        } else {
            &shader::GRASS_HANDHELD
        })?;
        let particle_alpha_sh = gpu.create_shader(&shader::PARTICLE_ALPHA)?;
        let particle_additive_sh = gpu.create_shader(&shader::PARTICLE_ADDITIVE)?;
        let sky_sh = gpu.create_shader(&shader::SKY)?;
        let water_sh = gpu.create_shader(&shader::WATER)?;
        let blit_sh = gpu.create_shader(&shader::BLIT)?;
        let backdrop_sh = gpu.create_shader(&shader::BACKDROP)?;

        const WORLD_ATTRS: [VertexAttr; 4] = [
            VertexAttr {
                location: 0,
                offset: 0,
                format: VertexFormat::Float3,
            },
            VertexAttr {
                location: 1,
                offset: 12,
                format: VertexFormat::Float3,
            },
            VertexAttr {
                location: 2,
                offset: 24,
                format: VertexFormat::Float2,
            },
            VertexAttr {
                location: 3,
                offset: 32,
                format: VertexFormat::UByte4Norm,
            },
        ];
        const SKIN_ATTRS: [VertexAttr; 2] = [
            VertexAttr {
                location: 4,
                offset: 0,
                format: VertexFormat::UByte4,
            },
            VertexAttr {
                location: 5,
                offset: 4,
                format: VertexFormat::UByte4Norm,
            },
        ];
        let world_layout = [VertexBufferLayout {
            stride: size_of::<Vertex>() as u32,
            step: VertexStep::PerVertex,
            attrs: &WORLD_ATTRS,
        }];
        let skinned_layout = [
            VertexBufferLayout {
                stride: size_of::<Vertex>() as u32,
                step: VertexStep::PerVertex,
                attrs: &WORLD_ATTRS,
            },
            VertexBufferLayout {
                stride: size_of::<SkinVertex>() as u32,
                step: VertexStep::PerVertex,
                attrs: &SKIN_ATTRS,
            },
        ];
        const WATER_ATTRS: [VertexAttr; 1] = [VertexAttr {
            location: 0,
            offset: 0,
            format: VertexFormat::Float3,
        }];
        let water_layout = [VertexBufferLayout {
            stride: size_of::<[f32; 3]>() as u32,
            step: VertexStep::PerVertex,
            attrs: &WATER_ATTRS,
        }];
        const GRASS_INST_ATTRS: [VertexAttr; 2] = [
            VertexAttr {
                location: 4,
                offset: 0,
                format: VertexFormat::Float4,
            },
            VertexAttr {
                location: 5,
                offset: 16,
                format: VertexFormat::UByte4Norm,
            },
        ];
        let grass_layout = [
            VertexBufferLayout {
                stride: size_of::<Vertex>() as u32,
                step: VertexStep::PerVertex,
                attrs: &WORLD_ATTRS,
            },
            VertexBufferLayout {
                stride: size_of::<GrassInstance>() as u32,
                step: VertexStep::PerInstance,
                attrs: &GRASS_INST_ATTRS,
            },
        ];
        const PARTICLE_QUAD_ATTRS: [VertexAttr; 2] = [
            VertexAttr {
                location: 0,
                offset: 0,
                format: VertexFormat::Float2,
            },
            VertexAttr {
                location: 1,
                offset: 8,
                format: VertexFormat::Float2,
            },
        ];
        const PARTICLE_INST_ATTRS: [VertexAttr; 2] = [
            VertexAttr {
                location: 2,
                offset: 0,
                format: VertexFormat::Float4,
            },
            VertexAttr {
                location: 3,
                offset: 16,
                format: VertexFormat::Float4,
            },
        ];
        let particle_layout = [
            VertexBufferLayout {
                stride: size_of::<ParticleQuadVertex>() as u32,
                step: VertexStep::PerVertex,
                attrs: &PARTICLE_QUAD_ATTRS,
            },
            VertexBufferLayout {
                stride: size_of::<ParticleInstance>() as u32,
                step: VertexStep::PerInstance,
                attrs: &PARTICLE_INST_ATTRS,
            },
        ];

        let mut make_pair = |sh: ShaderId,
                             layout: &[VertexBufferLayout<'_>],
                             depth: DepthState,
                             blend: Option<BlendState>,
                             polygon_offset: Option<PolygonOffset>,
                             label: &str|
         -> Result<[PipelineId; 2], String> {
            let mut base = PipelineDesc {
                shader: sh,
                vertex_buffers: layout,
                primitive: Primitive::Triangles,
                cull: CullMode::Back,
                front_face: FrontFace::Ccw,
                depth,
                blend,
                polygon_offset,
                has_depth_attachment: true,
                label,
                ..Default::default()
            };
            let single = gpu.create_pipeline(&base)?;
            base.cull = CullMode::None;
            let double = gpu.create_pipeline(&base)?;
            Ok([single, double])
        };

        let opaque = make_pair(
            world_opaque_sh,
            &world_layout,
            DepthState::LESS_WRITE,
            None,
            None,
            "opaque",
        )?;
        let splat = make_pair(
            world_alpha_sh,
            &world_layout,
            DepthState::LEQUAL_READ,
            Some(BlendState::ALPHA),
            Some(PolygonOffset {
                factor: -1.0,
                units: -1.0,
            }),
            "splat",
        )?;
        let alpha_test = make_pair(
            world_alpha_sh,
            &world_layout,
            DepthState::LESS_WRITE,
            None,
            None,
            "alpha_test",
        )?;
        let alpha_blend = make_pair(
            world_alpha_sh,
            &world_layout,
            DepthState::LESS_READ,
            Some(BlendState::ALPHA),
            None,
            "alpha_blend",
        )?;
        let additive = make_pair(
            world_alpha_sh,
            &world_layout,
            DepthState::LESS_READ,
            Some(BlendState::ADDITIVE),
            None,
            "additive",
        )?;
        let skinned_opaque = make_pair(
            world_skinned_opaque_sh,
            &skinned_layout,
            DepthState::LESS_WRITE,
            None,
            None,
            "skinned_opaque",
        )?;
        let skinned_alpha_test = make_pair(
            world_skinned_alpha_sh,
            &skinned_layout,
            DepthState::LESS_WRITE,
            None,
            None,
            "skinned_alpha_test",
        )?;
        let skinned_alpha_blend = make_pair(
            world_skinned_alpha_sh,
            &skinned_layout,
            DepthState::LESS_READ,
            Some(BlendState::ALPHA),
            None,
            "skinned_alpha_blend",
        )?;
        let skinned_additive = make_pair(
            world_skinned_alpha_sh,
            &skinned_layout,
            DepthState::LESS_READ,
            Some(BlendState::ADDITIVE),
            None,
            "skinned_additive",
        )?;
        let grass = gpu.create_pipeline(&PipelineDesc {
            shader: grass_sh,
            vertex_buffers: &grass_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_WRITE,
            blend: None,
            has_depth_attachment: true,
            label: "grass",
            ..Default::default()
        })?;
        let decal = gpu.create_pipeline(&PipelineDesc {
            shader: world_alpha_sh,
            vertex_buffers: &world_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_READ,
            blend: Some(BlendState::ALPHA),
            polygon_offset: Some(PolygonOffset {
                factor: -2.0,
                units: -2.0,
            }),
            has_depth_attachment: true,
            label: "decal",
            ..Default::default()
        })?;
        let particle_alpha = gpu.create_pipeline(&PipelineDesc {
            shader: particle_alpha_sh,
            vertex_buffers: &particle_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_READ,
            blend: Some(BlendState::ALPHA),
            has_depth_attachment: true,
            label: "particle_alpha",
            ..Default::default()
        })?;
        let particle_additive = gpu.create_pipeline(&PipelineDesc {
            shader: particle_additive_sh,
            vertex_buffers: &particle_layout,
            primitive: Primitive::Triangles,
            cull: CullMode::None,
            front_face: FrontFace::Ccw,
            depth: DepthState::LESS_READ,
            blend: Some(BlendState::ADDITIVE),
            has_depth_attachment: true,
            label: "particle_additive",
            ..Default::default()
        })?;
        let skyline = gpu.create_pipeline(&PipelineDesc {
            shader: world_opaque_sh,
            vertex_buffers: &world_layout,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: Some(BlendState::ALPHA),
            has_depth_attachment: true,
            label: "skyline",
            ..Default::default()
        })?;
        let sky = gpu.create_pipeline(&PipelineDesc {
            shader: sky_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: Some(BlendState::ALPHA),
            has_depth_attachment: true,
            label: "sky",
            ..Default::default()
        })?;
        let water = gpu.create_pipeline(&PipelineDesc {
            shader: water_sh,
            vertex_buffers: &water_layout,
            cull: CullMode::None,
            depth: DepthState::LESS_READ,
            blend: Some(BlendState::ALPHA),
            has_depth_attachment: true,
            label: "water",
            ..Default::default()
        })?;
        let blit = gpu.create_pipeline(&PipelineDesc {
            shader: blit_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: true,
            label: "blit",
            ..Default::default()
        })?;
        let backdrop = gpu.create_pipeline(&PipelineDesc {
            shader: backdrop_sh,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: None,
            has_depth_attachment: true,
            label: "backdrop",
            ..Default::default()
        })?;
        let desktop = if is_desktop {
            Some(DesktopPipelines::create(gpu, &world_layout, &skinned_layout)?)
        } else {
            None
        };

        Ok(Self {
            world_opaque_sh,
            world_alpha_sh,
            world_skinned_opaque_sh,
            world_skinned_alpha_sh,
            grass_sh,
            particle_alpha_sh,
            particle_additive_sh,
            sky_sh,
            water_sh,
            blit_sh,
            backdrop_sh,
            opaque,
            splat,
            alpha_test,
            alpha_blend,
            additive,
            skinned_opaque,
            skinned_alpha_test,
            skinned_alpha_blend,
            skinned_additive,
            grass,
            decal,
            particle_alpha,
            particle_additive,
            skyline,
            sky,
            water,
            blit,
            backdrop,
            desktop,
        })
    }

    fn destroy(&self, gpu: &mut GfxDevice) {
        if let Some(d) = &self.desktop {
            d.destroy(gpu);
        }
        for p in [
            self.opaque[0],
            self.opaque[1],
            self.splat[0],
            self.splat[1],
            self.alpha_test[0],
            self.alpha_test[1],
            self.alpha_blend[0],
            self.alpha_blend[1],
            self.additive[0],
            self.additive[1],
            self.skinned_opaque[0],
            self.skinned_opaque[1],
            self.skinned_alpha_test[0],
            self.skinned_alpha_test[1],
            self.skinned_alpha_blend[0],
            self.skinned_alpha_blend[1],
            self.skinned_additive[0],
            self.skinned_additive[1],
            self.grass,
            self.decal,
            self.particle_alpha,
            self.particle_additive,
            self.skyline,
            self.sky,
            self.water,
            self.blit,
            self.backdrop,
        ] {
            gpu.destroy_pipeline(p);
        }
        for s in [
            self.world_opaque_sh,
            self.world_alpha_sh,
            self.world_skinned_opaque_sh,
            self.world_skinned_alpha_sh,
            self.grass_sh,
            self.particle_alpha_sh,
            self.particle_additive_sh,
            self.sky_sh,
            self.water_sh,
            self.blit_sh,
            self.backdrop_sh,
        ] {
            gpu.destroy_shader(s);
        }
    }
}

struct PreparedBackdrop {
    tex: TextureId,
    uniforms: BackdropUniforms,
    has_tex: bool,
}

struct SceneLightingState {
    is_interior: bool,
    sun_dir: Vec3,
    sun_color: [f32; 3],
    ambient_color: [f32; 3],
    sky_color: [f32; 3],
    ground_color: [f32; 3],
    fog_color: [f32; 3],
    fog_near: f32,
    fog_far: f32,
}

pub struct Renderer {
    gpu: GfxDevice,
    requested_tier: RenderTier,
    active_tier: RenderTier,
    pipelines: Pipelines,
    hud: HudRenderer,
    vfx_vbo: BufferId,
    decal_vbo: BufferId,
    decal_draws: Vec<GpuDecalDraw>,
    particle_quad_vbo: BufferId,
    particle_quad_ebo: BufferId,
    particle_inst_vbos: Vec<BufferId>,
    particle_draws: Vec<GpuParticleDraw>,
    grass_enabled: bool,
    grass_patches: Vec<GpuGrassPatch>,
    skyline_vbo: BufferId,
    skyline_ebo: BufferId,
    skyline_cache: (u32, f32, f32),
    white_tex: TextureId,
    missing_tex: TextureId,
    flat_normal_tex: TextureId,
    black_tex: TextureId,
    white_shadow_tex: TextureId,
    procedural_water_noise_tex: TextureId,
    procedural_bullet_decal_tex: TextureId,
    procedural_blood_decal_tex: TextureId,
    water_noise_tex: TextureId,
    water_style: WaterStyle,
    video_tex: TextureId,
    video_tex_size: (u32, u32),
    textures: HashMap<String, CachedTexture>,
    cache_gen: u64,
    evicted_textures_total: usize,
    batches: Vec<GpuBatch>,
    script_surfaces: Vec<ScriptSurface>,
    motion_batches: Vec<usize>,
    actors: Vec<GpuActorGroup>,
    player_actor: Option<GpuActorGroup>,
    player_actor_pose: Option<ActorRenderPose>,
    world_items: Vec<GpuWorldItem>,
    swing_doors: Vec<GpuSwingDoor>,
    dynamic_mesh_cache: HashMap<String, Vec<GpuBatch>>,
    fallback_gib_batches: Vec<GpuBatch>,
    fallback_casing_batches: Vec<GpuBatch>,
    viewmodel: Option<GpuViewmodel>,
    viewmodel_hands: Option<Vec<GpuBatch>>,
    scale_target: Option<ScaleTarget>,
    shadow_rt: Option<RenderTargetId>,
    postfx_targets: Option<PostFxTargets>,
    prev_interior_shadow_light: Option<usize>,
    point_lights: Vec<PointLight>,
    water: Option<GpuWater>,
    lod_tiles: HashMap<LodTileKey, GpuLodTile>,
    lod_order: Vec<LodTileKey>,
    lod_textures: HashMap<String, GpuLodTexture>,
    lod_vram_bytes: usize,
    lod_evicted_tiles_total: usize,
    lod_evicted_textures_total: usize,
    lighting: SceneLightingState,
    pub mem_stats: GpuMemoryStats,
}

impl Renderer {
    pub fn new(gpu: GfxDevice) -> Result<Self, String> {
        Self::new_with_font(gpu, &FontConfig::default())
    }

    pub fn new_with_font(gpu: GfxDevice, font_cfg: &FontConfig) -> Result<Self, String> {
        let font = FontAtlas::from_config(font_cfg);
        Self::new_with_atlas_and_tier(gpu, font, RenderTier::Auto)
    }

    pub fn new_with_atlas(gpu: GfxDevice, font: FontAtlas) -> Result<Self, String> {
        Self::new_with_atlas_and_tier(gpu, font, RenderTier::Auto)
    }

    pub fn new_with_atlas_and_tier(
        mut gpu: GfxDevice,
        font: FontAtlas,
        requested_tier: RenderTier,
    ) -> Result<Self, String> {
        let active_tier = requested_tier.resolve_for_caps(gpu.caps().is_gles);
        let pipelines = Pipelines::create(&mut gpu, active_tier)?;
        let hud = HudRenderer::new_with_atlas(&mut gpu, font)?;
        let vfx_vbo = gpu.create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: BufferUsage::Stream,
            size: 0,
            data: None,
            label: "world_vfx_vbo",
        })?;
        let decal_vbo = gpu.create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: BufferUsage::Stream,
            size: 0,
            data: None,
            label: "surface_decal_vbo",
        })?;
        const PARTICLE_QUAD_VERTS: [ParticleQuadVertex; 4] = [
            ParticleQuadVertex {
                corner: [-1.0, -1.0],
                uv: [0.0, 1.0],
            },
            ParticleQuadVertex {
                corner: [1.0, -1.0],
                uv: [1.0, 1.0],
            },
            ParticleQuadVertex {
                corner: [1.0, 1.0],
                uv: [1.0, 0.0],
            },
            ParticleQuadVertex {
                corner: [-1.0, 1.0],
                uv: [0.0, 0.0],
            },
        ];
        const PARTICLE_QUAD_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];
        let particle_quad_vbo = gpu.create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: BufferUsage::Immutable,
            size: size_of::<[ParticleQuadVertex; 4]>(),
            data: Some(slice_as_bytes(&PARTICLE_QUAD_VERTS)),
            label: "particle_quad_vbo",
        })?;
        let particle_quad_ebo = gpu.create_buffer(&BufferDesc {
            kind: BufferKind::Index,
            usage: BufferUsage::Immutable,
            size: size_of::<[u32; 6]>(),
            data: Some(slice_as_bytes(&PARTICLE_QUAD_INDICES)),
            label: "particle_quad_ebo",
        })?;
        let white_tex = upload_solid_rgba(&mut gpu, [255, 255, 255, 255])?;
        let missing_tex = upload_solid_rgba(&mut gpu, [185, 175, 160, 255])?;
        let flat_normal_tex = upload_solid_rgba(&mut gpu, [128, 128, 255, 64])?;
        let black_tex = upload_solid_rgba(&mut gpu, [0, 0, 0, 255])?;
        let white_shadow_tex = upload_solid_rgba_nearest(&mut gpu, [255, 255, 255, 255])?;
        let procedural_water_noise_tex = upload_procedural_water_noise(&mut gpu)?;
        let procedural_bullet_decal_tex = upload_procedural_bullet_decal(&mut gpu)?;
        let procedural_blood_decal_tex = upload_procedural_blood_decal(&mut gpu)?;

        Ok(Self {
            gpu,
            requested_tier,
            active_tier,
            pipelines,
            hud,
            vfx_vbo,
            decal_vbo,
            decal_draws: Vec::new(),
            particle_quad_vbo,
            particle_quad_ebo,
            particle_inst_vbos: Vec::new(),
            particle_draws: Vec::new(),
            grass_enabled: true,
            grass_patches: Vec::new(),
            skyline_vbo: BufferId::INVALID,
            skyline_ebo: BufferId::INVALID,
            skyline_cache: (0, -100.0, -1000.0),
            white_tex,
            missing_tex,
            flat_normal_tex,
            black_tex,
            white_shadow_tex,
            procedural_water_noise_tex,
            procedural_bullet_decal_tex,
            procedural_blood_decal_tex,
            water_noise_tex: procedural_water_noise_tex,
            water_style: WaterStyle::default(),
            video_tex: TextureId::INVALID,
            video_tex_size: (0, 0),
            textures: HashMap::new(),
            cache_gen: 1,
            evicted_textures_total: 0,
            batches: Vec::new(),
            script_surfaces: Vec::new(),
            motion_batches: Vec::new(),
            actors: Vec::new(),
            player_actor: None,
            player_actor_pose: None,
            world_items: Vec::new(),
            swing_doors: Vec::new(),
            dynamic_mesh_cache: HashMap::new(),
            fallback_gib_batches: Vec::new(),
            fallback_casing_batches: Vec::new(),
            viewmodel: None,
            viewmodel_hands: None,
            scale_target: None,
            shadow_rt: None,
            postfx_targets: None,
            prev_interior_shadow_light: None,
            point_lights: Vec::new(),
            water: None,
            lod_tiles: HashMap::new(),
            lod_order: Vec::new(),
            lod_textures: HashMap::new(),
            lod_vram_bytes: 0,
            lod_evicted_tiles_total: 0,
            lod_evicted_textures_total: 0,
            lighting: SceneLightingState {
                is_interior: false,
                sun_dir: Vec3::new(0.4, -0.5, 0.75).normalize_or_z(),
                sun_color: [1.0, 0.95, 0.85],
                ambient_color: [0.45, 0.45, 0.45],
                sky_color: [0.68, 0.80, 0.95],
                ground_color: [0.55, 0.45, 0.35],
                fog_color: [0.80, 0.72, 0.60],
                fog_near: 4500.0,
                fog_far: 16500.0,
            },
            mem_stats: GpuMemoryStats::default(),
        })
    }

    /// Active resolved render tier (`RenderTier::Desktop` or `RenderTier::Handheld`).
    #[inline]
    pub fn render_tier(&self) -> RenderTier {
        self.active_tier
    }

    /// Requested render tier (`Auto`, `Handheld`, or `Desktop`).
    #[inline]
    pub fn requested_render_tier(&self) -> RenderTier {
        self.requested_tier
    }

    /// Returns `true` when any Desktop-only offscreen FBO (`shadow_rt` or `postfx_targets`,
    /// including half-res depth+normal and SSAO render targets) is currently allocated.
    /// Always `false` on `RenderTier::Handheld`.
    #[inline]
    pub fn has_desktop_fbo_targets(&self) -> bool {
        self.shadow_rt.is_some() || self.postfx_targets.is_some()
    }

    /// Returns `true` when Desktop half-res linear-depth+normal & SSAO render targets are active.
    #[inline]
    pub fn has_desktop_ssao_targets(&self) -> bool {
        self.postfx_targets.is_some()
    }

    /// Switch the runtime rendering tier (`Auto` / `Handheld` / `Desktop`), cleanly recreating
    /// shader pipelines and releasing Desktop-only FBOs when switching to `Handheld`.
    /// Returns `Ok(true)` if the resolved active tier changed.
    pub fn set_render_tier(&mut self, tier: RenderTier) -> Result<bool, String> {
        self.requested_tier = tier;
        let resolved = tier.resolve_for_caps(self.gpu.caps().is_gles);
        if resolved == self.active_tier {
            return Ok(false);
        }
        let new_pipes = Pipelines::create(&mut self.gpu, resolved)?;
        self.pipelines.destroy(&mut self.gpu);
        self.pipelines = new_pipes;
        self.active_tier = resolved;
        if resolved == RenderTier::Handheld {
            self.destroy_desktop_targets();
        }
        Ok(true)
    }

    /// Configure data-driven `WATR` surface colors, opacity, underwater fog, and optional noise map.
    pub fn set_water_style(
        &mut self,
        style: WaterStyle,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        let noise_tex = style
            .noise_tex
            .as_deref()
            .and_then(|p| self.try_get_or_upload_aux_texture(p, vfs, tex_pack, max_tex.min(256), compact_tex))
            .unwrap_or(self.procedural_water_noise_tex);
        self.water_noise_tex = noise_tex;
        self.water_style = style;
    }

    pub fn gl_info(&self) -> (String, String) {
        let caps = self.gpu.caps();
        (caps.renderer_name.clone(), caps.version_name.clone())
    }

    pub fn gfx_caps(&self) -> &GfxCaps {
        self.gpu.caps()
    }

    pub fn hud_font_name(&self) -> &str {
        self.hud.font_name()
    }

    pub fn hud_uses_ttf(&self) -> bool {
        self.hud.is_ttf()
    }

    /// Hot-swap the HUD font atlas texture (e.g. upgrading from the instant bitmap boot splash
    /// font to the dynamically loaded system CJK TTF atlas once its background thread finishes).
    pub fn replace_font_atlas(&mut self, font: FontAtlas) -> Result<(), String> {
        self.hud.replace_font_atlas(&mut self.gpu, font)
    }

    /// Clear current cell geometry while preserving the cross-cell GPU texture cache.
    pub fn clear_scene(&mut self) {
        self.motion_batches.clear();
        for surface in self.script_surfaces.drain(..) {
            if let Some(texture) = surface.replacement {
                self.gpu.destroy_texture(texture.id);
            }
        }
        for b in self.batches.drain(..) {
            delete_gpu_batch(&mut self.gpu, &b);
        }
        for actor in self.actors.drain(..) {
            for b in &actor.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        for item in self.world_items.drain(..) {
            for b in &item.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        for sd in self.swing_doors.drain(..) {
            for part in &sd.parts {
                for b in &part.batches {
                    delete_gpu_batch(&mut self.gpu, b);
                }
            }
        }
        for (_, batches) in self.dynamic_mesh_cache.drain() {
            for b in &batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        if let Some(w) = self.water.take() {
            self.gpu.destroy_buffer(w.vbo);
        }
        for gp in self.grass_patches.drain(..) {
            for b in &gp.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
            self.gpu.destroy_buffer(gp.inst_vbo);
        }
        self.decal_draws.clear();
        self.particle_draws.clear();
        self.point_lights.clear();
        self.prev_interior_shadow_light = None;
        self.mem_stats.geometry_vram_bytes = 0;
    }

    /// Toggle hardware-instanced `GRAS` rendering on/off at runtime.
    pub fn set_grass_enabled(&mut self, enabled: bool) {
        self.grass_enabled = enabled;
    }

    /// Number of uploaded unique `GRAS` species patches in the current scene.
    pub fn grass_patch_count(&self) -> usize {
        self.grass_patches.len()
    }

    /// Prepare dynamic surface decals (`IPCT`/`IPDS` + `TXST`) into `self.decal_vbo` before `render()`.
    pub fn prepare_decals(
        &mut self,
        decals: &[SurfaceDecal],
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        self.decal_draws.clear();
        if decals.is_empty() {
            return;
        }
        let mut verts: Vec<Vertex> = Vec::with_capacity(decals.len() * 6);
        // Group decals by resolved TextureId so decals sharing a texture draw in one call.
        let mut by_tex: Vec<(TextureId, Vec<Vertex>)> = Vec::new();
        for d in decals {
            let (tex_id, uv_rect) = match d.texture_path.as_deref().and_then(|p| {
                self.try_get_or_upload_aux_texture(p, vfs, tex_pack, max_tex.min(256), compact_tex)
            }) {
                Some(id) => (id, d.uv_rect),
                None => (
                    if d.is_blood {
                        self.procedural_blood_decal_tex
                    } else {
                        self.procedural_bullet_decal_tex
                    },
                    [0.0, 0.0, 1.0, 1.0],
                ),
            };
            let hw = d.width * 0.5;
            let hh = d.height * 0.5;
            let n = d.normal.normalize_or_z();
            let t = d.tangent.normalize_or_z();
            let b = n.cross(t).normalize_or_z();
            let p0 = d.pos.sub(t.scale(hw)).sub(b.scale(hh));
            let p1 = d.pos.add(t.scale(hw)).sub(b.scale(hh));
            let p2 = d.pos.add(t.scale(hw)).add(b.scale(hh));
            let p3 = d.pos.sub(t.scale(hw)).add(b.scale(hh));
            let fade = (1.0 - (d.age / 90.0).clamp(0.0, 1.0)).clamp(0.0, 1.0);
            let col = [
                (d.tint[0] * 255.0).round().clamp(0.0, 255.0) as u8,
                (d.tint[1] * 255.0).round().clamp(0.0, 255.0) as u8,
                (d.tint[2] * 255.0).round().clamp(0.0, 255.0) as u8,
                (d.tint[3] * fade * 255.0).round().clamp(0.0, 255.0) as u8,
            ];
            let n_arr = n.to_array();
            let [u0, v0, u1, v1] = uv_rect;
            let quad = [
                Vertex { pos: p0.to_array(), normal: n_arr, uv: [u0, v1], color: col },
                Vertex { pos: p1.to_array(), normal: n_arr, uv: [u1, v1], color: col },
                Vertex { pos: p2.to_array(), normal: n_arr, uv: [u1, v0], color: col },
                Vertex { pos: p0.to_array(), normal: n_arr, uv: [u0, v1], color: col },
                Vertex { pos: p2.to_array(), normal: n_arr, uv: [u1, v0], color: col },
                Vertex { pos: p3.to_array(), normal: n_arr, uv: [u0, v0], color: col },
            ];
            if let Some((_, list)) = by_tex.iter_mut().find(|(id, _)| *id == tex_id) {
                list.extend_from_slice(&quad);
            } else {
                by_tex.push((tex_id, quad.to_vec()));
            }
        }
        for (tex_id, group) in by_tex {
            let first = verts.len() as u32;
            let count = group.len() as u32;
            verts.extend_from_slice(&group);
            self.decal_draws.push(GpuDecalDraw {
                texture: tex_id,
                first_vertex: first,
                vertex_count: count,
            });
        }
        if !verts.is_empty() {
            self.gpu
                .update_buffer(self.decal_vbo, vertex_slice_bytes(&verts));
        }
    }

    /// Upload CPU-simulated particle batches into pooled per-batch instanced VBOs before `render()`.
    pub fn prepare_particles(
        &mut self,
        pool: &ParticlePool,
        cam_pos: Vec3,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        self.particle_draws.clear();
        if pool.is_empty() {
            return;
        }
        let (alpha_batches, add_batches) = pool.collect_batches(cam_pos);
        let mut slot = 0usize;
        for (additive, list) in [(false, alpha_batches), (true, add_batches)] {
            for (tex_path, instances) in list {
                if instances.is_empty() {
                    continue;
                }
                while self.particle_inst_vbos.len() <= slot {
                    if let Ok(buf) = self.gpu.create_buffer(&BufferDesc {
                        kind: BufferKind::Vertex,
                        usage: BufferUsage::Stream,
                        size: 0,
                        data: None,
                        label: "particle_inst_vbo",
                    }) {
                        self.particle_inst_vbos.push(buf);
                    } else {
                        return;
                    }
                }
                let inst_vbo = self.particle_inst_vbos[slot];
                slot += 1;
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        instances.as_ptr() as *const u8,
                        instances.len() * size_of::<ParticleInstance>(),
                    )
                };
                self.gpu.update_buffer(inst_vbo, bytes);
                let (tex_id, has_tex) = match tex_path.as_deref().and_then(|p| {
                    self.try_get_or_upload_aux_texture(p, vfs, tex_pack, max_tex.min(256), compact_tex)
                }) {
                    Some(tid) => (tid, true),
                    None => (self.white_tex, false),
                };
                self.particle_draws.push(GpuParticleDraw {
                    inst_vbo,
                    texture: tex_id,
                    has_tex,
                    instance_count: instances.len() as u32,
                    additive,
                });
            }
        }
    }

    /// Free all uploaded World LOD GPU buffers and diffuse textures (called on interior entry & `Drop`).
    pub fn clear_world_lod(&mut self) {
        for (_, tile) in self.lod_tiles.drain() {
            self.gpu.destroy_buffer(tile.ebo);
            self.gpu.destroy_buffer(tile.vbo);
            self.lod_evicted_tiles_total += 1;
        }
        for (_, tex) in self.lod_textures.drain() {
            if tex.id.is_valid() && tex.id != self.missing_tex && tex.id != self.white_tex {
                self.gpu.destroy_texture(tex.id);
                self.lod_evicted_textures_total += 1;
            }
        }
        self.lod_order.clear();
        self.lod_vram_bytes = 0;
    }

    #[inline]
    pub fn has_world_lod(&self) -> bool {
        !self.lod_tiles.is_empty()
    }

    #[inline]
    pub fn lod_vram_bytes(&self) -> usize {
        self.lod_vram_bytes
    }

    /// Return `(active_tiles, active_triangles, vram_bytes, evicted_tiles_total)`.
    pub fn lod_stats(&self) -> (usize, usize, usize, usize) {
        let tris: usize = self.lod_tiles.values().map(|t| t.triangle_count).sum();
        (
            self.lod_tiles.len(),
            tris,
            self.lod_vram_bytes,
            self.lod_evicted_tiles_total,
        )
    }

    /// Synchronize GPU World LOD meshes & diffuse textures with `mgr.active_keys()`, evicting
    /// stale buffers/textures with real `glDeleteBuffers`/`glDeleteTextures` within `24 MiB`.
    pub fn sync_world_lod(
        &mut self,
        mgr: &WorldLodManager,
        vfs: Option<&Vfs>,
        lod_pack: Option<&LodPack>,
    ) {
        let desired_set: HashSet<LodTileKey> = mgr.active_keys().iter().copied().collect();
        // 1. Delete GPU buffers for tiles no longer active.
        let stale: Vec<LodTileKey> = self
            .lod_tiles
            .keys()
            .copied()
            .filter(|k| !desired_set.contains(k))
            .collect();
        for key in stale {
            if let Some(tile) = self.lod_tiles.remove(&key) {
                self.gpu.destroy_buffer(tile.ebo);
                self.gpu.destroy_buffer(tile.vbo);
                self.lod_evicted_tiles_total += 1;
            }
        }

        // 2. Upload newly active tiles and update model Z offsets on existing tiles.
        for &key in mgr.active_keys().iter().take(LOD_MAX_ACTIVE_TILES) {
            let Some(data) = mgr.get_tile(&key) else {
                continue;
            };
            let model = Mat4::from_transform(&Transform {
                translation: Vec3::new(data.origin_xy[0], data.origin_xy[1], data.z_offset),
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            });
            if let Some(existing) = self.lod_tiles.get_mut(&key) {
                existing.model = model;
                existing.aabb = data.aabb;
                continue;
            }
            if data.vertices.is_empty() || data.indices.len() < 3 {
                continue;
            }
            let (vbo, ebo) = upload_mesh(&mut self.gpu, &data.vertices, &data.indices);
            let geom_bytes = data.vertices.len() * size_of::<Vertex>()
                + data.indices.len() * size_of::<u32>();
            let is_terrain = key.kind == LodTileKind::Terrain;
            let tex_key = data.diffuse_key.clone();
            if let Some(ref tk) = tex_key {
                if !self.lod_textures.contains_key(tk) {
                    self.upload_lod_texture(tk, is_terrain, vfs, lod_pack);
                }
            }
            self.lod_tiles.insert(
                key,
                GpuLodTile {
                    vbo,
                    ebo,
                    index_count: data.indices.len() as u32,
                    tex_key,
                    model,
                    aabb: data.aabb,
                    geom_bytes,
                    triangle_count: data.triangle_count,
                    is_terrain,
                },
            );
        }

        // 3. Sweep unreferenced LOD diffuse textures with real `glDeleteTextures`.
        let used_tex: HashSet<String> = self
            .lod_tiles
            .values()
            .filter_map(|t| t.tex_key.clone())
            .collect();
        let stale_tex: Vec<String> = self
            .lod_textures
            .keys()
            .filter(|k| !used_tex.contains(*k))
            .cloned()
            .collect();
        for tk in stale_tex {
            if let Some(tex) = self.lod_textures.remove(&tk) {
                if tex.id.is_valid() && tex.id != self.missing_tex && tex.id != self.white_tex {
                    self.gpu.destroy_texture(tex.id);
                    self.lod_evicted_textures_total += 1;
                }
            }
        }

        // 4. Enforce strict `LOD_MAX_MEMORY_BYTES` (`24 MiB`) by dropping tail tiles if needed.
        self.lod_order = mgr
            .active_keys()
            .iter()
            .copied()
            .filter(|k| self.lod_tiles.contains_key(k))
            .collect();
        self.recompute_lod_vram();
        while self.lod_vram_bytes > LOD_MAX_MEMORY_BYTES {
            let Some(drop_key) = self.lod_order.pop() else {
                break;
            };
            if let Some(tile) = self.lod_tiles.remove(&drop_key) {
                self.gpu.destroy_buffer(tile.ebo);
                self.gpu.destroy_buffer(tile.vbo);
                self.lod_evicted_tiles_total += 1;
            }
            self.recompute_lod_vram();
        }
    }

    fn recompute_lod_vram(&mut self) {
        let gb: usize = self.lod_tiles.values().map(|t| t.geom_bytes).sum();
        let tb: usize = self.lod_textures.values().map(|t| t.bytes).sum();
        self.lod_vram_bytes = gb.saturating_add(tb);
    }

    fn upload_lod_texture(
        &mut self,
        tex_key: &str,
        clamp_edge: bool,
        vfs: Option<&Vfs>,
        lod_pack: Option<&LodPack>,
    ) {
        let sampler = trilinear_sampler(clamp_edge);
        let supports_etc2 = self.gpu.caps().supports_etc2;
        // 1. Prefer pre-baked ETC2 mip-chain from `world_lod.oblod`.
        if let Some(lp) = lod_pack {
            if let Ok(Some(enc)) = lp.read_texture(tex_key) {
                let uploaded = if supports_etc2 {
                    let fmt = match enc.format {
                        Etc2Format::Rgb8 => TextureFormat::Etc2Rgb8,
                        Etc2Format::Rgba8Eac => TextureFormat::Etc2Rgba8,
                    };
                    let mut mips = Vec::with_capacity(enc.mip_count as usize);
                    for lvl in 0..enc.mip_count {
                        if let Some((mw, mh, slice)) = enc.mip_slice(lvl) {
                            mips.push(TextureMip {
                                width: mw,
                                height: mh,
                                data: slice,
                            });
                        }
                    }
                    self.gpu
                        .create_texture(&TextureDesc {
                            width: enc.width,
                            height: enc.height,
                            format: fmt,
                            sampler,
                            mips: &mips,
                            generate_mipmaps: false,
                            label: "lod_etc2",
                        })
                        .ok()
                        .map(|id| (id, enc.data.len()))
                } else {
                    let mut decoded = Vec::with_capacity(enc.mip_count as usize);
                    let mut tot = 0usize;
                    for lvl in 0..enc.mip_count {
                        if let Some((mw, mh, slice)) = enc.mip_slice(lvl) {
                            let rgba = decode_etc2_rgba(slice, mw, mh, enc.format);
                            tot += rgba.len();
                            decoded.push((mw, mh, rgba));
                        }
                    }
                    let mips: Vec<TextureMip<'_>> = decoded
                        .iter()
                        .map(|(mw, mh, data)| TextureMip {
                            width: *mw,
                            height: *mh,
                            data: data.as_slice(),
                        })
                        .collect();
                    let (bw, bh) = decoded.first().map(|(w, h, _)| (*w, *h)).unwrap_or((1, 1));
                    self.gpu
                        .create_texture(&TextureDesc {
                            width: bw,
                            height: bh,
                            format: TextureFormat::Rgba8,
                            sampler,
                            mips: &mips,
                            generate_mipmaps: false,
                            label: "lod_etc2_rgba",
                        })
                        .ok()
                        .map(|id| (id, tot))
                };
                if let Some((id, bytes)) = uploaded {
                    self.lod_textures
                        .insert(tex_key.to_string(), GpuLodTexture { id, bytes });
                    return;
                }
            }
        }
        // 2. Fallback to raw VFS DDS (capped at 128px for terrain LOD lean VRAM, 256px for buildings).
        if let Some(vfs) = vfs {
            let max_dim = if clamp_edge { 128 } else { 256 };
            if let Ok(raw) = vfs.read(tex_key) {
                if let Ok(img) = decode_dds(&raw, max_dim) {
                    let bytes = (img.width as usize) * (img.height as usize) * 4;
                    if let Ok(id) = self.gpu.create_texture(&TextureDesc {
                        width: img.width,
                        height: img.height,
                        format: TextureFormat::Rgba8,
                        sampler,
                        mips: &[TextureMip {
                            width: img.width,
                            height: img.height,
                            data: &img.rgba,
                        }],
                        generate_mipmaps: true,
                        label: "lod_dds",
                    }) {
                        self.lod_textures
                            .insert(tex_key.to_string(), GpuLodTexture { id, bytes });
                        return;
                    }
                }
            }
        }
        // Fallback sentinel prevents repeated failing reads.
        self.lod_textures.insert(
            tex_key.to_string(),
            GpuLodTexture {
                id: self.missing_tex,
                bytes: 0,
            },
        );
    }

    pub fn upload_scene(
        &mut self,
        scene: &Scene,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        self.clear_scene();
        self.cache_gen += 1;
        let cur_gen = self.cache_gen;

        self.lighting = SceneLightingState {
            is_interior: scene.is_interior,
            sun_dir: scene.sun_dir,
            sun_color: scene.sun_color,
            ambient_color: scene.ambient_color,
            sky_color: scene.sky_color,
            ground_color: scene.ground_color,
            fog_color: scene.fog_color,
            fog_near: scene.fog_near,
            fog_far: scene.fog_far,
        };
        self.point_lights = scene.point_lights.clone();

        let load_pbr = self.active_tier == RenderTier::Desktop;
        // 1. Collect all unique texture paths for this scene and parallel-load cache misses across CPU cores.
        //    STRICT MALI-G31 / HANDHELD INVARIANT: never preload or upload `_n.dds` normal maps on Handheld!
        let mut needed: HashSet<String> = HashSet::new();
        let mut needed_rgba8: HashSet<String> = HashSet::new();
        let mut collect_batch_tex = |b: &openbryo_world::MeshBatch| {
            if let Some(p) = &b.texture_path {
                needed.insert(p.clone());
            }
            if load_pbr {
                if let Some(np) = &b.material.normal_map {
                    needed_rgba8.insert(np.clone());
                }
                if let Some(gp) = &b.material.glow_map {
                    needed_rgba8.insert(gp.clone());
                } else if let Some(mp) = &b.material.env_mask {
                    needed_rgba8.insert(mp.clone());
                }
            }
        };
        for b in &scene.batches {
            collect_batch_tex(b);
        }
        for a in &scene.actors {
            for b in &a.batches {
                collect_batch_tex(b);
            }
        }
        for item in &scene.world_items {
            for b in &item.batches {
                collect_batch_tex(b);
            }
        }
        for tb in &scene.target_bottles {
            for b in &tb.batches {
                collect_batch_tex(b);
            }
        }
        for sd in &scene.swing_doors {
            for part in &sd.parts {
                for b in &part.batches {
                    collect_batch_tex(b);
                }
            }
        }
        for gp in &scene.grass_patches {
            for b in &gp.batches {
                collect_batch_tex(b);
            }
        }
        for pe in &scene.particle_emitters {
            if let Some(p) = pe.emitter.texture_path.as_deref() {
                if !self.textures.contains_key(p) {
                    needed.insert(p.to_string());
                }
            }
        }
        self.preload_textures_parallel(&needed, vfs, tex_pack, max_tex, compact_tex);
        if load_pbr && !needed_rgba8.is_empty() {
            // Normal/glow/env-mask maps carry tangent XY+spec or linear masks -> always RGBA8 (non-compact).
            self.preload_textures_parallel(&needed_rgba8, vfs, tex_pack, max_tex.min(1024), false);
        }

        // 2. Upload static world batches
        for batch in &scene.batches {
            if batch.indices.is_empty() || batch.vertices.is_empty() {
                continue;
            }
            let gb = self.upload_mesh_batch(
                batch,
                None,
                BufferUsage::Immutable,
                vfs,
                tex_pack,
                max_tex,
                compact_tex,
                true,
            );
            if gb.motion.is_some() {
                self.motion_batches.push(self.batches.len());
            }
            if let Some(target) = batch.material.texture_target.as_deref() {
                self.script_surfaces.push(ScriptSurface {
                    target: target.clone(), batch: self.batches.len(), original: gb.texture,
                    requested: None, replacement: None,
                });
            }
            self.batches.push(gb);
        }

        // 3. Upload actor groups (1:1 aligned with `scene.actors` & `actor.batches`).
        //    Skinned batches with `<= MAX_SKIN_BONES` also upload immutable `skin_src_vbo` +
        //    8 B/vert `skin_weights_vbo` for GPU hardware skinning!
        for actor in &scene.actors {
            let mut gpu_batches = Vec::with_capacity(actor.batches.len());
            let mut bone_palettes = Vec::with_capacity(actor.batches.len());
            let batch_rigs = actor.skin_rig.as_ref().map(|r| r.batch_rigs.as_slice());
            for (bi, batch) in actor.batches.iter().enumerate() {
                let brig = batch_rigs.and_then(|s| s.get(bi));
                let gb = self.upload_mesh_batch(
                    batch,
                    brig,
                    BufferUsage::Dynamic,
                    vfs,
                    tex_pack,
                    max_tex,
                    compact_tex,
                    true,
                );
                bone_palettes.push(None);
                gpu_batches.push(gb);
            }
            self.actors.push(GpuActorGroup {
                transform: actor.transform,
                aabb: actor.aabb,
                phase: actor.phase,
                batches: gpu_batches,
                bone_palettes,
                use_cpu_skin: false,
            });
        }

        // 4. Upload loose pickable world items
        for item in &scene.world_items {
            let mut gpu_batches = Vec::with_capacity(item.batches.len());
            for batch in &item.batches {
                if batch.indices.is_empty() || batch.vertices.is_empty() {
                    continue;
                }
                gpu_batches.push(self.upload_mesh_batch(
                    batch,
                    None,
                    BufferUsage::Immutable,
                    vfs,
                    tex_pack,
                    max_tex,
                    compact_tex,
                    true,
                ));
            }
            if !gpu_batches.is_empty() {
                self.world_items.push(GpuWorldItem {
                    form_id: item.form_id,
                    aabb: item.aabb,
                    batches: gpu_batches,
                });
            }
        }
        // 4b. Upload shootable target bottles into world_items so hidden_refs hides shattered bottles automatically
        for tb in &scene.target_bottles {
            let mut gpu_batches = Vec::with_capacity(tb.batches.len());
            for batch in &tb.batches {
                if batch.indices.is_empty() || batch.vertices.is_empty() {
                    continue;
                }
                gpu_batches.push(self.upload_mesh_batch(
                    batch,
                    None,
                    BufferUsage::Immutable,
                    vfs,
                    tex_pack,
                    max_tex,
                    compact_tex,
                    true,
                ));
            }
            if !gpu_batches.is_empty() {
                self.world_items.push(GpuWorldItem {
                    form_id: tb.form_id,
                    aabb: tb.aabb,
                    batches: gpu_batches,
                });
            }
        }

        // 4c. Upload animated swinging/sliding door leaves (1:1 aligned with `scene.swing_doors`)
        for sd in &scene.swing_doors {
            let base_xform = refr_transform(sd.pos.to_array(), sd.rot, sd.scale);
            let mut gpu_parts = Vec::with_capacity(sd.parts.len());
            for part in &sd.parts {
                let mut p_batches = Vec::with_capacity(part.batches.len());
                for batch in &part.batches {
                    if batch.indices.is_empty() || batch.vertices.is_empty() {
                        continue;
                    }
                    let mut gb = self.upload_mesh_batch(
                        batch,
                        None,
                        BufferUsage::Immutable,
                        vfs,
                        tex_pack,
                        max_tex,
                        compact_tex,
                        true,
                    );
                    gb.max_draw_dist = 0.0;
                    p_batches.push(gb);
                }
                if !p_batches.is_empty() {
                    gpu_parts.push(GpuSwingDoorPart {
                        parent_xform: part.parent_xform,
                        closed_local: part.closed_local,
                        open_local: part.open_local,
                        batches: p_batches,
                    });
                }
            }
            self.swing_doors.push(GpuSwingDoor {
                base_xform,
                // Exact swept world AABB across closed (0.0), mid-swing (0.5), and open (1.0) poses.
                aabb: sd.swept_world_aabb(),
                parts: gpu_parts,
            });
        }

        if scene.water.is_some() || !scene.extra_water_planes.is_empty() {
            self.water = upload_water_planes(&mut self.gpu, scene.water, &scene.extra_water_planes);
        }

        // 4d. Upload hardware-instanced `GRAS` species meshes & initial instance buffers
        for gp in &scene.grass_patches {
            if gp.instances.is_empty() || gp.batches.is_empty() {
                continue;
            }
            let mut g_batches = Vec::with_capacity(gp.batches.len());
            for batch in &gp.batches {
                if batch.indices.is_empty() || batch.vertices.is_empty() {
                    continue;
                }
                let gb = self.upload_mesh_batch(
                    batch,
                    None,
                    BufferUsage::Immutable,
                    vfs,
                    tex_pack,
                    max_tex.min(256),
                    compact_tex,
                    false,
                );
                g_batches.push(gb);
            }
            if g_batches.is_empty() {
                continue;
            }
            let inst_bytes = unsafe {
                std::slice::from_raw_parts(
                    gp.instances.as_ptr() as *const u8,
                    gp.instances.len() * size_of::<GrassInstance>(),
                )
            };
            if let Ok(inst_vbo) = self.gpu.create_buffer(&BufferDesc {
                kind: BufferKind::Vertex,
                usage: BufferUsage::Stream,
                size: inst_bytes.len(),
                data: Some(inst_bytes),
                label: "grass_inst_vbo",
            }) {
                self.mem_stats.geometry_vram_bytes += inst_bytes.len();
                self.grass_patches.push(GpuGrassPatch {
                    batches: g_batches,
                    wave_period: gp.wave_period,
                    all_instances: gp.instances.clone(),
                    inst_vbo,
                    uploaded_count: gp.instances.len() as u32,
                });
            }
        }

        // Evict stale textures only if persistent cache exceeds 96 MiB budget
        self.evict_stale_textures_if_needed(cur_gen);
        self.recompute_texture_stats();
    }

    /// Load or clear the equipped first-person weapon viewmodel (checking packed `.obmsh` first,
    /// then falling back to raw NIF in `Vfs`).
    pub fn set_viewmodel_weapon(
        &mut self,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        mesh_pack: Option<&MeshPack>,
        model_path: Option<&str>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        if let Some(cur) = &self.viewmodel {
            if model_path == Some(cur.model_path.as_str()) {
                return;
            }
        }
        // Clear previous viewmodel GPU buffers
        if let Some(old) = self.viewmodel.take() {
            for b in &old.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        let Some(path) = model_path else {
            return;
        };

        let mut vm_batches = Vec::new();
        let mut aabb = Aabb::EMPTY;
        let sighting_node;
        let projectile_node;
        let shell_casing_node;

        if let Some(pm) = mesh_pack.and_then(|mp| mp.get(path)) {
            aabb = pm.aabb;
            sighting_node = pm.sighting_node;
            projectile_node = pm.projectile_node;
            shell_casing_node = pm.shell_casing_node;
            for batch in &pm.batches {
                if batch.vertices.is_empty() || batch.indices.is_empty() {
                    continue;
                }
                let mut gb = self.upload_mesh_batch(
                    batch,
                    None,
                    BufferUsage::Immutable,
                    vfs,
                    tex_pack,
                    max_tex,
                    compact_tex,
                    false,
                );
                gb.max_draw_dist = 0.0;
                vm_batches.push(gb);
            }
        } else {
            let Ok(bytes) = vfs.read(path) else {
                return;
            };
            // Weapon NIFs prefix animated gun parts (slide `##nmBar`, trigger, hammer, bolt, clip) with `##`,
            // so disable actor gore-cap filtering here to preserve the complete firearm geometry!
            let Ok(nif) = parse_nif_with_skeleton(
                &bytes,
                None,
                NifLoadOptions {
                    skip_gore_caps: false,
                    ..Default::default()
                },
            ) else {
                return;
            };
            sighting_node = nif.sighting_node;
            projectile_node = nif.projectile_node;
            shell_casing_node = nif.shell_casing_node;

            for mesh in &nif.meshes {
                if mesh.positions.is_empty() || mesh.indices.is_empty() {
                    continue;
                }
                // Skip invisible trigger/muzzle/projectile helper nodes if any
                let nlow = mesh.node_name.to_ascii_lowercase();
                if nlow.contains("projectile") || nlow.contains("muzzle") || nlow.contains("shell")
                {
                    continue;
                }
                let alpha_mode = match mesh.alpha_mode {
                    NifAlphaMode::Opaque => AlphaMode::Opaque,
                    NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
                    NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
                    NifAlphaMode::Additive => AlphaMode::Additive,
                };
                let mut verts = Vec::with_capacity(mesh.positions.len());
                let mut sub_aabb = Aabb::EMPTY;
                for i in 0..mesh.positions.len() {
                    let p = mesh.positions[i];
                    aabb.expand(p);
                    sub_aabb.expand(p);
                    verts.push(Vertex {
                        pos: p.to_array(),
                        normal: mesh.normals[i].to_array(),
                        uv: mesh.uvs[i].to_array(),
                        color: mesh.colors[i],
                    });
                }
                let tmp_batch = openbryo_world::MeshBatch {
                    vertices: verts,
                    indices: mesh.indices.clone(),
                    texture_path: mesh.diffuse_texture.clone(),
                    alpha_mode,
                    double_sided: mesh.double_sided,
                    unlit: mesh.unlit,
                    layer: 0,
                    aabb: sub_aabb,
                    max_draw_dist: 0.0,
                    material: MaterialProps::from_nif_mesh(mesh),
                };
                vm_batches.push(self.upload_mesh_batch(
                    &tmp_batch,
                    None,
                    BufferUsage::Immutable,
                    vfs,
                    tex_pack,
                    max_tex,
                    compact_tex,
                    false,
                ));
            }
        }

        if vm_batches.is_empty() || !aabb.is_valid() {
            return;
        }

        let ext = aabb.max.sub(aabb.min);
        let max_dim = ext.x.max(ext.y).max(ext.z).max(1.0);
        // Normalize weapon length so pistols (~20u) and rifles (~68u) frame comfortably in first-person view.
        let desired_len = if max_dim > 30.0 { 24.0 } else { 13.5 };
        let norm_scale = (desired_len / max_dim).clamp(0.30, 1.25);

        // Fallout: New Vegas firearm NIFs are modeled side-on: +X = barrel forward, +Y = up (grip->sights), +Z = thickness.
        // Map (+X, +Y, +Z) -> camera (+Y forward, +Z up, +X right), a proper rotation with det = +1.
        let align_rot = if ext.x >= ext.y && ext.x >= ext.z {
            Mat3::from_rows([
                0.0, 0.0, 1.0, //
                1.0, 0.0, 0.0, //
                0.0, 1.0, 0.0, //
            ])
        } else if ext.z > ext.x && ext.z > ext.y {
            Mat3::from_axis_angle(Vec3::X, (-24.0_f32).to_radians())
        } else {
            Mat3::IDENTITY
        };

        self.viewmodel = Some(GpuViewmodel {
            model_path: path.to_string(),
            batches: vm_batches,
            local_center: aabb.center(),
            norm_scale,
            align_rot,
            sighting_node,
            projectile_node,
            shell_casing_node,
        });
        self.recompute_texture_stats();
    }

    /// Compute the exact world-space `(muzzle_pos, eject_pos)` transformed through the active
    /// viewmodel rig matrix (`ProjectileNode` / `ShellCasingNode`), with camera-relative fallback.
    pub fn viewmodel_muzzle_and_eject_world(
        &self,
        camera: &Camera,
        anim: ViewmodelAnim,
    ) -> (Vec3, Vec3) {
        let fwd = camera.forward();
        let right = camera.right();
        let up = camera.up();
        let fallback_muzzle = camera
            .pos
            .add(fwd.scale(26.0))
            .add(right.scale(5.5))
            .add(up.scale(-4.0));
        let fallback_eject = camera
            .pos
            .add(fwd.scale(18.0))
            .add(right.scale(7.5))
            .add(up.scale(-3.2));

        let Some(vm) = self.viewmodel.as_ref() else {
            return (fallback_muzzle, fallback_eject);
        };
        let (_, wpn_xf) = compute_viewmodel_transforms(Some(vm), camera, anim);
        let Some(wxf) = wpn_xf else {
            return (fallback_muzzle, fallback_eject);
        };

        let muzzle = vm
            .projectile_node
            .map(|p| wxf.transform_point(p))
            .filter(|p| p.sub(camera.pos).length_sq() < 120.0 * 120.0)
            .unwrap_or(fallback_muzzle);
        let raw_eject = vm
            .shell_casing_node
            .map(|p| wxf.transform_point(p))
            .filter(|p| p.sub(camera.pos).length_sq() < 120.0 * 120.0)
            .unwrap_or(fallback_eject);
        // Guarantee forward clearance in front of camera lens so casings arc cleanly in view.
        let eject_fwd = raw_eject.sub(camera.pos).dot(fwd);
        let eject = if eject_fwd < 18.0 {
            raw_eject.add(fwd.scale(18.0 - eject_fwd))
        } else {
            raw_eject
        };
        (muzzle, eject)
    }

    /// Ensure procedural fallback meshes and lazy-loaded NIF batches exist for `props`
    /// (`dynamic_mesh_cache` bounded to 24 entries, cleared on `clear_scene`).
    pub fn prepare_dynamic_props(
        &mut self,
        props: &[DynamicPropDraw],
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        mesh_pack: Option<&MeshPack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        if props.is_empty() {
            return;
        }
        if self.fallback_gib_batches.is_empty() {
            let gib_mb = build_procedural_gib_batch();
            let mut gb = self.upload_mesh_batch(
                &gib_mb,
                None,
                BufferUsage::Immutable,
                vfs,
                tex_pack,
                max_tex,
                compact_tex,
                false,
            );
            gb.max_draw_dist = 0.0;
            self.fallback_gib_batches.push(gb);
        }
        if self.fallback_casing_batches.is_empty() {
            let cas_mb = build_procedural_casing_batch();
            let mut gb = self.upload_mesh_batch(
                &cas_mb,
                None,
                BufferUsage::Immutable,
                vfs,
                tex_pack,
                max_tex,
                compact_tex,
                false,
            );
            gb.max_draw_dist = 0.0;
            self.fallback_casing_batches.push(gb);
        }

        const MAX_DYNAMIC_MESH_CACHE: usize = 24;
        for prop in props {
            if prop.is_casing || prop.model_path.is_empty() {
                continue;
            }
            let norm = normalize_vfs_path(&prop.model_path);
            if norm.is_empty() || self.dynamic_mesh_cache.contains_key(&norm) {
                continue;
            }
            if self.dynamic_mesh_cache.len() >= MAX_DYNAMIC_MESH_CACHE {
                continue;
            }
            let mut gpu_batches = Vec::new();
            if let Some(pm) = mesh_pack.and_then(|mp| mp.get(&norm)) {
                for batch in &pm.batches {
                    if batch.vertices.is_empty() || batch.indices.is_empty() {
                        continue;
                    }
                    let mut gb = self.upload_mesh_batch(
                        batch,
                        None,
                        BufferUsage::Immutable,
                        vfs,
                        tex_pack,
                        max_tex,
                        compact_tex,
                        false,
                    );
                    gb.max_draw_dist = 0.0;
                    gpu_batches.push(gb);
                }
            } else if let Ok(bytes) = vfs.read(&norm) {
                if let Ok(nif) = parse_nif_with_skeleton(
                    &bytes,
                    None,
                    NifLoadOptions {
                        skip_gore_caps: false,
                        ..Default::default()
                    },
                ) {
                    for mesh in &nif.meshes {
                        if mesh.positions.is_empty() || mesh.indices.is_empty() {
                            continue;
                        }
                        let alpha_mode = match mesh.alpha_mode {
                            NifAlphaMode::Opaque => AlphaMode::Opaque,
                            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
                            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
                            NifAlphaMode::Additive => AlphaMode::Additive,
                        };
                        let mut verts = Vec::with_capacity(mesh.positions.len());
                        let mut sub_aabb = Aabb::EMPTY;
                        for i in 0..mesh.positions.len() {
                            let p = mesh.positions[i];
                            sub_aabb.expand(p);
                            verts.push(Vertex {
                                pos: p.to_array(),
                                normal: mesh.normals[i].to_array(),
                                uv: mesh.uvs[i].to_array(),
                                color: mesh.colors[i],
                            });
                        }
                        let tmp = openbryo_world::MeshBatch {
                            vertices: verts,
                            indices: mesh.indices.clone(),
                            texture_path: mesh.diffuse_texture.clone(),
                            alpha_mode,
                            double_sided: mesh.double_sided,
                            unlit: mesh.unlit,
                            layer: 0,
                            aabb: sub_aabb,
                            max_draw_dist: 0.0,
                            material: MaterialProps::from_nif_mesh(mesh),
                        };
                        let mut gb = self.upload_mesh_batch(
                            &tmp,
                            None,
                            BufferUsage::Immutable,
                            vfs,
                            tex_pack,
                            max_tex,
                            compact_tex,
                            false,
                        );
                        gb.max_draw_dist = 0.0;
                        gpu_batches.push(gb);
                    }
                }
            }
            self.dynamic_mesh_cache.insert(norm, gpu_batches);
        }
    }

    /// Upload or clear the 3rd-person playable `ActorInstance` GPU buffers.
    pub fn set_player_actor(
        &mut self,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        actor: Option<&openbryo_world::actors::ActorInstance>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        if let Some(old) = self.player_actor.take() {
            for b in &old.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        let Some(actor) = actor else {
            self.player_actor_pose = None;
            return;
        };
        let mut gpu_batches = Vec::with_capacity(actor.batches.len());
        let mut bone_palettes = Vec::with_capacity(actor.batches.len());
        let batch_rigs = actor.skin_rig.as_ref().map(|r| r.batch_rigs.as_slice());
        for (bi, batch) in actor.batches.iter().enumerate() {
            let brig = batch_rigs.and_then(|s| s.get(bi));
            let mut gb = self.upload_mesh_batch(
                batch,
                brig,
                BufferUsage::Dynamic,
                vfs,
                tex_pack,
                max_tex,
                compact_tex,
                false,
            );
            gb.max_draw_dist = 0.0;
            gpu_batches.push(gb);
            bone_palettes.push(None);
        }
        self.player_actor = Some(GpuActorGroup {
            transform: actor.transform,
            aabb: actor.aabb,
            phase: 0.0,
            batches: gpu_batches,
            bone_palettes,
            use_cpu_skin: false,
        });
        self.recompute_texture_stats();
    }

    pub fn set_player_actor_pose(&mut self, pose: Option<ActorRenderPose>) {
        self.player_actor_pose = pose;
    }

    pub fn update_player_actor_vertices(&mut self, batches: &[Vec<Vertex>]) {
        let Some(actor) = self.player_actor.as_mut() else {
            return;
        };
        actor.use_cpu_skin = true;
        for (gb, verts) in actor.batches.iter().zip(batches.iter()) {
            if verts.is_empty() || verts.len() != gb.vertex_count || !gb.vbo.is_valid() {
                continue;
            }
            self.gpu.update_buffer(gb.vbo, vertex_slice_bytes(verts));
        }
    }

    /// Update compact GPU hardware-skinning bone palettes for the 3rd-person player actor.
    pub fn update_player_actor_bone_palettes(&mut self, palettes: &[Option<Vec<[[f32; 4]; 3]>>]) {
        let Some(actor) = self.player_actor.as_mut() else {
            return;
        };
        apply_actor_bone_palettes(actor, palettes);
    }

    pub fn set_viewmodel_hands(
        &mut self,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        batches: Option<&[openbryo_world::MeshBatch]>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        if let Some(old) = self.viewmodel_hands.take() {
            for b in &old {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        let Some(batches) = batches else {
            return;
        };
        let mut gpu_batches = Vec::with_capacity(batches.len());
        for batch in batches {
            if batch.vertices.is_empty() || batch.indices.is_empty() {
                continue;
            }
            let mut gb = self.upload_mesh_batch(
                batch,
                None,
                BufferUsage::Dynamic,
                vfs,
                tex_pack,
                max_tex,
                compact_tex,
                false,
            );
            gb.max_draw_dist = 0.0;
            gpu_batches.push(gb);
        }
        if !gpu_batches.is_empty() {
            self.viewmodel_hands = Some(gpu_batches);
        }
    }

    pub fn update_viewmodel_hands_vertices(&mut self, batches: &[Vec<Vertex>]) {
        let Some(hands) = self.viewmodel_hands.as_ref() else {
            return;
        };
        for (gb, verts) in hands.iter().zip(batches.iter()) {
            if verts.is_empty() || verts.len() != gb.vertex_count || !gb.vbo.is_valid() {
                continue;
            }
            self.gpu.update_buffer(gb.vbo, vertex_slice_bytes(verts));
        }
    }

    /// Update dynamic vertex buffers for an animated actor via the RHI's ring/orphaned upload path,
    /// switching that actor onto its CPU-skinned VBO (used for lip-sync head morphs or > 96 bones).
    pub fn update_actor_vertices(&mut self, actor_idx: usize, batches: &[Vec<Vertex>]) {
        let Some(actor) = self.actors.get_mut(actor_idx) else {
            return;
        };
        actor.use_cpu_skin = true;
        for (gb, verts) in actor.batches.iter().zip(batches.iter()) {
            if verts.is_empty() || verts.len() != gb.vertex_count || !gb.vbo.is_valid() {
                continue;
            }
            self.gpu.update_buffer(gb.vbo, vertex_slice_bytes(verts));
        }
    }

    /// Update compact per-batch GPU hardware-skinning bone palettes (`<= 96` `mat3x4` = `4,608` B)
    /// for `actor_idx`, bypassing per-vertex CPU skinning & dynamic VBO uploads!
    pub fn update_actor_bone_palettes(
        &mut self,
        actor_idx: usize,
        palettes: &[Option<Vec<[[f32; 4]; 3]>>],
    ) {
        let Some(actor) = self.actors.get_mut(actor_idx) else {
            return;
        };
        apply_actor_bone_palettes(actor, palettes);
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_mesh_batch(
        &mut self,
        batch: &openbryo_world::MeshBatch,
        skin_rig: Option<&SkinBatchRig>,
        vbo_usage: BufferUsage,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
        track_vram: bool,
    ) -> GpuBatch {
        let texture = match batch.texture_path.as_deref() {
            Some(path) => self.get_or_upload_texture(path, vfs, tex_pack, max_tex, compact_tex),
            None => self.white_tex,
        };
        let load_pbr = self.active_tier == RenderTier::Desktop;
        let aux_max = max_tex.min(1024);
        let (normal_texture, has_normal_map) = if load_pbr {
            match batch.material.normal_map.as_deref().and_then(|p| {
                self.try_get_or_upload_aux_texture(p, vfs, tex_pack, aux_max, false)
            }) {
                Some(tid) => (tid, true),
                None => (self.flat_normal_tex, false),
            }
        } else {
            (self.flat_normal_tex, false)
        };
        let (glow_texture, has_glow_map, has_env_mask) = if load_pbr {
            if let Some(tid) = batch.material.glow_map.as_deref().and_then(|p| {
                self.try_get_or_upload_aux_texture(p, vfs, tex_pack, aux_max, false)
            }) {
                (tid, true, false)
            } else if let Some(tid) = batch.material.env_mask.as_deref().and_then(|p| {
                self.try_get_or_upload_aux_texture(p, vfs, tex_pack, aux_max, false)
            }) {
                (tid, false, true)
            } else {
                (self.black_tex, false, false)
            }
        } else {
            (self.black_tex, false, false)
        };

        let (vbo, ebo) = upload_mesh_usage(&mut self.gpu, &batch.vertices, &batch.indices, vbo_usage);
        if track_vram {
            self.mem_stats.geometry_vram_bytes += batch.vertices.len() * size_of::<Vertex>()
                + batch.indices.len() * size_of::<u32>();
        }

        let (skin_src_vbo, skin_weights_vbo) = if let Some(brig) = skin_rig {
            if !brig.bones.is_empty()
                && brig.bones.len() <= MAX_SKIN_BONES
                && brig.src_positions.len() == batch.vertices.len()
                && brig.bone_indices.len() == batch.vertices.len()
                && !batch.vertices.is_empty()
            {
                let mut src_verts = Vec::with_capacity(batch.vertices.len());
                let mut skin_verts = Vec::with_capacity(batch.vertices.len());
                for i in 0..batch.vertices.len() {
                    let v = batch.vertices[i];
                    src_verts.push(Vertex {
                        pos: brig.src_positions[i],
                        normal: brig.src_normals[i],
                        uv: v.uv,
                        color: v.color,
                    });
                    let bi = brig.bone_indices[i];
                    let bw = brig.bone_weights[i];
                    skin_verts.push(SkinVertex {
                        bone_indices: [
                            bi[0].min((MAX_SKIN_BONES - 1) as u16) as u8,
                            bi[1].min((MAX_SKIN_BONES - 1) as u16) as u8,
                            bi[2].min((MAX_SKIN_BONES - 1) as u16) as u8,
                            bi[3].min((MAX_SKIN_BONES - 1) as u16) as u8,
                        ],
                        bone_weights: bw,
                    });
                }
                let svbo = self
                    .gpu
                    .create_buffer(&BufferDesc {
                        kind: BufferKind::Vertex,
                        usage: BufferUsage::Immutable,
                        size: 0,
                        data: Some(vertex_slice_bytes(&src_verts)),
                        label: "skin_src_vbo",
                    })
                    .unwrap_or(BufferId::INVALID);
                let wvbo = self
                    .gpu
                    .create_buffer(&BufferDesc {
                        kind: BufferKind::Vertex,
                        usage: BufferUsage::Immutable,
                        size: 0,
                        data: Some(slice_as_bytes(&skin_verts)),
                        label: "skin_weights_vbo",
                    })
                    .unwrap_or(BufferId::INVALID);
                if track_vram && svbo.is_valid() && wvbo.is_valid() {
                    self.mem_stats.geometry_vram_bytes +=
                        src_verts.len() * (size_of::<Vertex>() + size_of::<SkinVertex>());
                }
                (svbo, wvbo)
            } else {
                (BufferId::INVALID, BufferId::INVALID)
            }
        } else {
            (BufferId::INVALID, BufferId::INVALID)
        };

        GpuBatch {
            visibility_ref: batch.material.visibility_ref,
            motion: batch.material.motion.as_deref().map(|binding| Box::new(motion::AnimatedBatch {
                binding: binding.clone(), original: batch.aabb, matrix: Mat4::IDENTITY,
            })),
            vbo,
            ebo,
            skin_src_vbo,
            skin_weights_vbo,
            vertex_count: batch.vertices.len(),
            index_count: batch.indices.len() as u32,
            texture,
            normal_texture,
            glow_texture,
            has_normal_map,
            has_glow_map,
            has_env_mask,
            is_skin: batch.material.is_skin,
            emissive_color: batch.material.emissive_color,
            spec_strength: batch.material.spec_strength,
            glossiness: batch.material.glossiness,
            env_scale: batch.material.env_scale,
            alpha_mode: batch.alpha_mode,
            double_sided: batch.double_sided,
            unlit: batch.unlit,
            aabb: batch.aabb,
            max_draw_dist: batch.max_draw_dist,
        }
    }

    /// Render a single crisp Fallout loading splash frame immediately before blocking on cell load.
    pub fn render_loading_screen(&mut self, width: i32, height: i32, message: &str) {
        let w = width.max(1);
        let h = height.max(1);
        let state = HudState {
            overlay: UiOverlay::Loading(LoadingUiState {
                destination: message.to_string(),
                tip: String::new(),
                lore_tag: String::new(),
                progress: 0.65,
                spinner_phase: 0.8,
            }),
            ..Default::default()
        };
        let hud_verts = self.hud.prepare(&mut self.gpu, w, h, &state);
        self.gpu.resize(w as u32, h as u32);
        {
            let mut pass = self
                .gpu
                .begin_pass(None, PassAction::clear([0.05, 0.04, 0.03, 1.0]));
            pass.set_viewport(0, 0, w, h);
            self.hud.draw_prepared(&mut pass, hud_verts, w, h);
        }
        self.gpu.commit();
    }

    /// Render an authentic full-screen Fallout Loading Screen with real DDS/ETC2 artwork,
    /// destination banner, rotating roulette wheel spinner, and bilingual/LSCR wasteland tip.
    #[allow(clippy::too_many_arguments)]
    pub fn render_loading_screen_art(
        &mut self,
        width: i32,
        height: i32,
        lang: UiLang,
        tex_path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        loading: LoadingUiState,
    ) {
        let bd = BackdropSpec {
            tex_path,
            pan_phase: loading.spinner_phase * 0.4,
            darken_alpha: 0.16,
        };
        let state = HudState {
            lang,
            overlay: UiOverlay::Loading(loading),
            ..Default::default()
        };
        self.render_backdrop_and_hud(Some(&bd), vfs, tex_pack, &state, width, height);
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_backdrop(
        &mut self,
        tex_path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        pan_phase: f32,
        darken_alpha: f32,
        w: i32,
        h: i32,
    ) -> PreparedBackdrop {
        let (tex, tw, th, has_tex) = if !tex_path.is_empty() {
            let norm = openbryo_formats::normalize_vfs_path(tex_path);
            let id = self.get_or_upload_backdrop_texture(&norm, vfs, tex_pack);
            if let Some(entry) = self.textures.get(&norm) {
                let valid = entry.kind != TexStorageKind::Missing && entry.id != self.missing_tex;
                (id, entry.width.max(1), entry.height.max(1), valid)
            } else {
                (self.missing_tex, 1024, 512, false)
            }
        } else {
            (self.missing_tex, 1024, 512, false)
        };
        let (uv_scale, uv_offset) = compute_backdrop_uv_rect(tw, th, w, h, pan_phase);
        PreparedBackdrop {
            tex,
            uniforms: BackdropUniforms {
                uv_rect: [uv_scale[0], uv_scale[1], uv_offset[0], uv_offset[1]],
                params: [
                    darken_alpha.clamp(0.0, 0.92),
                    1.0,
                    if has_tex { 1.0 } else { 0.0 },
                    0.0,
                ],
            },
            has_tex,
        }
    }

    /// Draw a full-screen Fallout DDS/ETC2 artwork backdrop with aspect-preserving cover-crop,
    /// subtle Ken Burns zoom/pan (`1.00..1.05`), and dark gradient vignette scrim.
    /// Falls back cleanly to a warm Fallout-amber atmospheric gradient if the texture is absent.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_backdrop_texture(
        &mut self,
        tex_path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        pan_phase: f32,
        darken_alpha: f32,
        width: i32,
        height: i32,
    ) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        let prep = self.prepare_backdrop(tex_path, vfs, tex_pack, pan_phase, darken_alpha, w, h);
        let pipeline = self.pipelines.backdrop;
        let mut pass = self.gpu.begin_pass(None, PassAction::load());
        pass.set_viewport(0, 0, w, h);
        record_backdrop(&mut pass, pipeline, prep.tex, &prep.uniforms);
        prep.has_tex
    }

    #[allow(clippy::too_many_arguments)]
    fn render_backdrop_and_hud_into(
        &mut self,
        target: Option<RenderTargetId>,
        backdrop: Option<&BackdropSpec<'_>>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        hud_state: &HudState,
        w: i32,
        h: i32,
    ) {
        let prep = if let Some(bd) = backdrop {
            self.prepare_backdrop(
                bd.tex_path,
                vfs,
                tex_pack,
                bd.pan_phase,
                bd.darken_alpha,
                w,
                h,
            )
        } else {
            self.prepare_backdrop("", vfs, tex_pack, 0.0, 0.25, w, h)
        };
        let hud_verts = self.hud.prepare(&mut self.gpu, w, h, hud_state);
        if target.is_none() {
            self.gpu.resize(w as u32, h as u32);
        }
        let pipeline = self.pipelines.backdrop;
        let mut pass = self
            .gpu
            .begin_pass(target, PassAction::clear([0.05, 0.035, 0.02, 1.0]));
        pass.set_viewport(0, 0, w, h);
        record_backdrop(&mut pass, pipeline, prep.tex, &prep.uniforms);
        self.hud.draw_prepared(&mut pass, hud_verts, w, h);
    }

    /// Render a full-screen Fallout artwork backdrop plus single-draw-call HUD directly to the
    /// window framebuffer without requiring any 3D world geometry to be loaded.
    pub fn render_backdrop_and_hud(
        &mut self,
        backdrop: Option<&BackdropSpec<'_>>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        hud_state: &HudState,
        width: i32,
        height: i32,
    ) {
        self.render_backdrop_and_hud_into(
            None,
            backdrop,
            vfs,
            tex_pack,
            hud_state,
            width.max(1),
            height.max(1),
        );
        self.gpu.commit();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_rgba_frame_and_hud_into(
        &mut self,
        target: Option<RenderTargetId>,
        rgba: &[u8],
        img_w: u32,
        img_h: u32,
        hud_state: &HudState,
        w: i32,
        h: i32,
    ) -> bool {
        let expected = (img_w as usize) * (img_h as usize) * 4;
        if img_w == 0 || img_h == 0 || rgba.len() < expected {
            return false;
        }
        if !self.video_tex.is_valid() || self.video_tex_size != (img_w, img_h) {
            self.gpu.destroy_texture(self.video_tex);
            let Ok(tex) = self.gpu.create_texture(&TextureDesc {
                width: img_w,
                height: img_h,
                format: TextureFormat::Rgba8,
                sampler: SamplerDesc::linear_clamp(),
                mips: &[TextureMip {
                    width: img_w,
                    height: img_h,
                    data: &rgba[..expected],
                }],
                generate_mipmaps: false,
                label: "video_frame",
            }) else {
                return false;
            };
            self.video_tex = tex;
            self.video_tex_size = (img_w, img_h);
        } else {
            self.gpu
                .update_texture_region(self.video_tex, 0, 0, img_w, img_h, &rgba[..expected]);
        }

        let hud_verts = self.hud.prepare(&mut self.gpu, w, h, hud_state);
        if target.is_none() {
            self.gpu.resize(w as u32, h as u32);
        }

        // Aspect-preserving letterbox viewport inside (w, h)
        let vid_aspect = (img_w as f32) / (img_h as f32);
        let win_aspect = (w as f32) / (h as f32);
        let (vx, vy, vw, vh) = if vid_aspect > win_aspect {
            let nh = ((w as f32) / vid_aspect).round().max(1.0) as i32;
            (0, (h - nh) / 2, w, nh)
        } else {
            let nw = ((h as f32) * vid_aspect).round().max(1.0) as i32;
            ((w - nw) / 2, 0, nw, h)
        };
        let bd_u = BackdropUniforms {
            uv_rect: [1.0, 1.0, 0.0, 0.0],
            params: [0.04, 0.35, 1.0, 0.0],
        };
        let pipeline = self.pipelines.backdrop;
        let video_tex = self.video_tex;
        let mut pass = self
            .gpu
            .begin_pass(target, PassAction::clear([0.02, 0.015, 0.01, 1.0]));
        pass.set_viewport(vx, vy, vw, vh);
        record_backdrop(&mut pass, pipeline, video_tex, &bd_u);
        pass.set_viewport(0, 0, w, h);
        self.hud.draw_prepared(&mut pass, hud_verts, w, h);
        true
    }

    /// Render a decoded `.obvid` RGBA8888 video frame (aspect-preserving letterbox) + HUD directly
    /// to the window framebuffer, reusing a single texture (zero per-frame allocations).
    pub fn render_rgba_frame_and_hud(
        &mut self,
        rgba: &[u8],
        img_w: u32,
        img_h: u32,
        hud_state: &HudState,
        width: i32,
        height: i32,
    ) {
        if self.render_rgba_frame_and_hud_into(
            None,
            rgba,
            img_w,
            img_h,
            hud_state,
            width.max(1),
            height.max(1),
        ) {
            self.gpu.commit();
        }
    }

    /// Render a decoded `.obvid` RGBA8888 video frame + HUD into an offscreen target and save to PPM.
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba_frame_and_hud_to_ppm<P: AsRef<Path>>(
        &mut self,
        img_w: u32,
        img_h: u32,
        rgba: &[u8],
        width: i32,
        height: i32,
        hud_state: &HudState,
        out_path: P,
    ) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        let rt = self.gpu.create_render_target(&RenderTargetDesc {
            width: w as u32,
            height: h as u32,
            with_depth: true,
            sampler: SamplerDesc::linear_clamp(),
            label: "video_ppm_rt",
        })?;
        let ok = self.render_rgba_frame_and_hud_into(Some(rt), rgba, img_w, img_h, hud_state, w, h);
        let res = if ok {
            self.gpu.save_target_ppm(rt, w as u32, h as u32, out_path)
        } else {
            Err("invalid RGBA video frame dimensions or buffer length".into())
        };
        self.gpu.destroy_render_target(rt);
        self.gpu.commit();
        res
    }

    /// Render a full-screen Fallout artwork backdrop + HUD into an offscreen target and save to PPM.
    #[allow(clippy::too_many_arguments)]
    pub fn render_backdrop_hud_to_ppm<P: AsRef<Path>>(
        &mut self,
        backdrop: Option<&BackdropSpec<'_>>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        hud_state: &HudState,
        width: i32,
        height: i32,
        out_path: P,
    ) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        let rt = self.gpu.create_render_target(&RenderTargetDesc {
            width: w as u32,
            height: h as u32,
            with_depth: true,
            sampler: SamplerDesc::linear_clamp(),
            label: "backdrop_ppm_rt",
        })?;
        self.render_backdrop_and_hud_into(Some(rt), backdrop, vfs, tex_pack, hud_state, w, h);
        let res = self.gpu.save_target_ppm(rt, w as u32, h as u32, out_path);
        self.gpu.destroy_render_target(rt);
        self.gpu.commit();
        res
    }

    fn preload_textures_parallel(
        &mut self,
        needed: &HashSet<String>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        let cur_gen = self.cache_gen;
        let mut missing = Vec::new();
        for p in needed {
            if let Some(entry) = self.textures.get_mut(p) {
                entry.last_used_gen = cur_gen;
            } else {
                missing.push(p.as_str());
            }
        }
        if missing.is_empty() {
            return;
        }

        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2)
            .min(missing.len());
        let supports_etc2 = self.gpu.caps().supports_etc2;
        stream_texture_uploads(
            &missing,
            workers,
            |path| decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex, supports_etc2),
            |path, payload| {
                self.upload_decoded_texture(path.to_owned(), payload, false);
            },
        );
    }

    fn upload_decoded_texture(
        &mut self,
        path: String,
        payload: Option<DecodedTexPayload>,
        clamp_edge: bool,
    ) -> TextureId {
        let texture = payload.and_then(|data| self.create_decoded_texture(data, clamp_edge))
            .unwrap_or(CachedTexture {
                id: self.missing_tex, width: 1, height: 1, bytes: 0, etc2_bytes: 0,
                last_used_gen: self.cache_gen, kind: TexStorageKind::Missing,
            });
        let id = texture.id;
        self.textures.insert(path, texture);
        id
    }

    fn create_decoded_texture(
        &mut self, data: DecodedTexPayload, clamp_edge: bool,
    ) -> Option<CachedTexture> {
        let sampler = trilinear_sampler(clamp_edge);
        let uploaded = match data {
            DecodedTexPayload::Rgb565 {
                width,
                height,
                pixels,
                vram_bytes,
            } => self
                .gpu
                .create_texture(&TextureDesc {
                    width,
                    height,
                    format: TextureFormat::Rgb565,
                    sampler,
                    mips: &[TextureMip {
                        width,
                        height,
                        data: slice_as_bytes(&pixels),
                    }],
                    generate_mipmaps: true,
                    label: "tex_rgb565",
                })
                .ok()
                .map(|id| (id, width, height, vram_bytes, 0, TexStorageKind::Rgb565)),
            DecodedTexPayload::Rgba8 {
                width,
                height,
                pixels,
                vram_bytes,
            } => self
                .gpu
                .create_texture(&TextureDesc {
                    width,
                    height,
                    format: TextureFormat::Rgba8,
                    sampler,
                    mips: &[TextureMip {
                        width,
                        height,
                        data: &pixels,
                    }],
                    generate_mipmaps: true,
                    label: "tex_rgba8",
                })
                .ok()
                .map(|id| (id, width, height, vram_bytes, 0, TexStorageKind::Rgba8)),
            DecodedTexPayload::Etc2Compressed(enc) => {
                let fmt = match enc.format {
                    Etc2Format::Rgb8 => TextureFormat::Etc2Rgb8,
                    Etc2Format::Rgba8Eac => TextureFormat::Etc2Rgba8,
                };
                let mut mips = Vec::with_capacity(enc.mip_count as usize);
                for level in 0..enc.mip_count {
                    if let Some((mw, mh, slice)) = enc.mip_slice(level) {
                        mips.push(TextureMip {
                            width: mw,
                            height: mh,
                            data: slice,
                        });
                    }
                }
                let etc2_sz = enc.data.len();
                let kind = match enc.format {
                    Etc2Format::Rgb8 => TexStorageKind::Etc2Rgb8,
                    Etc2Format::Rgba8Eac => TexStorageKind::Etc2Rgba8,
                };
                self.gpu
                    .create_texture(&TextureDesc {
                        width: enc.width,
                        height: enc.height,
                        format: fmt,
                        sampler,
                        mips: &mips,
                        generate_mipmaps: false,
                        label: "tex_etc2",
                    })
                    .ok()
                    .map(|id| (id, enc.width, enc.height, etc2_sz, etc2_sz, kind))
            }
            DecodedTexPayload::Etc2DecodedMips {
                format,
                etc2_bytes,
                vram_bytes,
                mips,
            } => {
                let (bw, bh) = mips.first().map(|(w, h, _)| (*w, *h)).unwrap_or((1, 1));
                let views: Vec<TextureMip<'_>> = mips
                    .iter()
                    .map(|(mw, mh, px)| TextureMip {
                        width: *mw,
                        height: *mh,
                        data: px.as_slice(),
                    })
                    .collect();
                let kind = match format {
                    Etc2Format::Rgb8 => TexStorageKind::Etc2Rgb8,
                    Etc2Format::Rgba8Eac => TexStorageKind::Etc2Rgba8,
                };
                self.gpu
                    .create_texture(&TextureDesc {
                        width: bw,
                        height: bh,
                        format: TextureFormat::Rgba8,
                        sampler,
                        mips: &views,
                        generate_mipmaps: false,
                        label: "tex_etc2_rgba",
                    })
                    .ok()
                    .map(|id| (id, bw, bh, vram_bytes, etc2_bytes, kind))
            }
        };

        let (id, width, height, bytes, etc2_bytes, kind) = uploaded?;
        Some(CachedTexture {
            id, width, height, bytes, etc2_bytes, last_used_gen: self.cache_gen, kind,
        })
    }

    /// Synchronize only the small set of named surfaces registered at scene upload.
    /// Rebuilding a streamed scene binds the current overrides again on its first draw.
    pub fn sync_script_textures(
        &mut self,
        overrides: &HashMap<TextureTarget, String>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) {
        let mut changed = false;
        for index in 0..self.script_surfaces.len() {
            let surface = &self.script_surfaces[index];
            let path = overrides.get(&surface.target);
            if surface.requested.as_ref() == path {
                continue;
            }
            let replacement = path.and_then(|path| {
                let data = decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex,
                    self.gpu.caps().supports_etc2)?;
                self.create_decoded_texture(data, false)
            });
            let surface = &mut self.script_surfaces[index];
            // Record a missing path too. Do not retry an unavailable asset every frame.
            surface.requested = path.cloned();
            if let Some(old) = surface.replacement.take() {
                self.gpu.destroy_texture(old.id);
            }
            self.batches[surface.batch].texture = replacement.as_ref().map_or(surface.original, |t| t.id);
            surface.replacement = replacement;
            changed = true;
        }
        if changed {
            self.recompute_texture_stats();
        }
    }

    fn get_or_upload_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) -> TextureId {
        let cur_gen = self.cache_gen;
        if let Some(entry) = self.textures.get_mut(path) {
            entry.last_used_gen = cur_gen;
            return entry.id;
        }

        let supports_etc2 = self.gpu.caps().supports_etc2;
        let payload =
            decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex, supports_etc2);
        self.upload_decoded_texture(path.to_string(), payload, false)
    }

    fn try_get_or_upload_aux_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) -> Option<TextureId> {
        let cur_gen = self.cache_gen;
        if let Some(entry) = self.textures.get_mut(path) {
            entry.last_used_gen = cur_gen;
            return if entry.kind == TexStorageKind::Missing || entry.id == self.missing_tex {
                None
            } else {
                Some(entry.id)
            };
        }
        let supports_etc2 = self.gpu.caps().supports_etc2;
        let payload =
            decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex, supports_etc2);
        let id = self.upload_decoded_texture(path.to_string(), payload, false);
        if id == self.missing_tex {
            None
        } else {
            Some(id)
        }
    }

    fn get_or_upload_backdrop_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
    ) -> TextureId {
        let cur_gen = self.cache_gen;
        if let Some(entry) = self.textures.get_mut(path) {
            entry.last_used_gen = cur_gen;
            return entry.id;
        }

        // Decode backdrops up to 1024px so full-screen Fallout artwork stays razor sharp.
        let supports_etc2 = self.gpu.caps().supports_etc2;
        let payload = decode_texture_payload(path, vfs, tex_pack, 1024, false, supports_etc2);
        let id = self.upload_decoded_texture(path.to_string(), payload, true);
        self.recompute_texture_stats();
        id
    }

    /// Current live GPU VRAM texture cache footprint (bytes).
    pub fn texture_cache_bytes(&self) -> usize {
        self.live_textures().map(|t| t.bytes).sum()
    }

    fn live_textures(&self) -> impl Iterator<Item = &CachedTexture> {
        self.textures.values().chain(self.script_surfaces.iter().filter_map(|s| s.replacement.as_ref()))
    }

    /// Cumulative count of GPU textures evicted via `glDeleteTextures`.
    pub fn evicted_texture_count(&self) -> usize {
        self.evicted_textures_total
    }

    /// Evict unreferenced GPU textures from earlier scene generations via real `glDeleteTextures`.
    /// When `aggressive` is `true` (e.g. Fast Travel or major cell transition), trims down to 50%
    /// of `MAX_TEXTURE_CACHE_BYTES` (or evicts all stale textures when over 50%); otherwise enforces
    /// the strict `MAX_TEXTURE_CACHE_BYTES` cap (`<= 64 MiB` Linux, `<= 96 MiB` macOS).
    pub fn evict_unreferenced_textures(&mut self, aggressive: bool) -> usize {
        let cur_gen = self.cache_gen;
        let mut total_bytes = self.texture_cache_bytes();
        let trigger_bytes = if aggressive {
            MAX_TEXTURE_CACHE_BYTES / 2
        } else {
            MAX_TEXTURE_CACHE_BYTES
        };
        if total_bytes <= trigger_bytes {
            return 0;
        }
        let target_bytes = if aggressive {
            MAX_TEXTURE_CACHE_BYTES / 2
        } else {
            (MAX_TEXTURE_CACHE_BYTES * 3) / 4
        };
        let mut candidates: Vec<(u64, String)> = self
            .textures
            .iter()
            .filter(|(_, t)| t.last_used_gen < cur_gen && t.kind != TexStorageKind::Missing)
            .map(|(k, t)| (t.last_used_gen, k.clone()))
            .collect();
        candidates.sort_unstable_by_key(|(g, _)| *g);
        let mut evicted = 0usize;
        for (_, key) in candidates {
            if total_bytes <= target_bytes {
                break;
            }
            if let Some(removed) = self.textures.remove(&key) {
                total_bytes = total_bytes.saturating_sub(removed.bytes);
                if removed.kind != TexStorageKind::Missing && removed.id != self.missing_tex {
                    self.gpu.destroy_texture(removed.id);
                    evicted += 1;
                    self.evicted_textures_total += 1;
                }
            }
        }
        if evicted > 0 {
            self.recompute_texture_stats();
        }
        evicted
    }

    fn evict_stale_textures_if_needed(&mut self, _cur_gen: u64) {
        let _ = self.evict_unreferenced_textures(false);
    }

    fn recompute_texture_stats(&mut self) {
        let mut count = 0usize;
        let mut rgb565 = 0usize;
        let mut rgba8 = 0usize;
        let mut etc2_rgb8 = 0usize;
        let mut etc2_rgba8 = 0usize;
        let mut missing = 0usize;
        let mut bytes = 0usize;
        let mut etc2_bytes = 0usize;
        for t in self.live_textures() {
            match t.kind {
                TexStorageKind::Missing => missing += 1,
                TexStorageKind::Rgb565 => {
                    count += 1;
                    rgb565 += 1;
                    bytes += t.bytes;
                }
                TexStorageKind::Rgba8 => {
                    count += 1;
                    rgba8 += 1;
                    bytes += t.bytes;
                }
                TexStorageKind::Etc2Rgb8 => {
                    count += 1;
                    etc2_rgb8 += 1;
                    bytes += t.bytes;
                    etc2_bytes += t.etc2_bytes;
                }
                TexStorageKind::Etc2Rgba8 => {
                    count += 1;
                    etc2_rgba8 += 1;
                    bytes += t.bytes;
                    etc2_bytes += t.etc2_bytes;
                }
            }
        }
        self.mem_stats.texture_count = count;
        self.mem_stats.compact_rgb565_count = rgb565;
        self.mem_stats.rgba8_count = rgba8;
        self.mem_stats.etc2_rgb8_count = etc2_rgb8;
        self.mem_stats.etc2_rgba8_count = etc2_rgba8;
        self.mem_stats.missing_textures = missing;
        self.mem_stats.texture_vram_bytes = bytes;
        self.mem_stats.etc2_vram_bytes = etc2_bytes;
    }

    fn ensure_scale_target(&mut self, w: i32, h: i32) -> Option<RenderTargetId> {
        if let Some(st) = &self.scale_target {
            if st.width == w && st.height == h {
                return Some(st.rt);
            }
        }
        self.destroy_scale_target();
        let rt = self
            .gpu
            .create_render_target(&RenderTargetDesc {
                width: w as u32,
                height: h as u32,
                with_depth: true,
                sampler: SamplerDesc::linear_clamp(),
                label: "scale_target",
            })
            .ok()?;
        self.scale_target = Some(ScaleTarget {
            rt,
            width: w,
            height: h,
        });
        Some(rt)
    }

    fn destroy_scale_target(&mut self) {
        if let Some(st) = self.scale_target.take() {
            self.gpu.destroy_render_target(st.rt);
        }
    }

    fn ensure_shadow_target(&mut self) -> Option<RenderTargetId> {
        if let Some(rt) = self.shadow_rt {
            return Some(rt);
        }
        let rt = self
            .gpu
            .create_render_target(&RenderTargetDesc {
                width: SHADOW_MAP_RES,
                height: SHADOW_MAP_RES,
                with_depth: true,
                // Nearest filter is mandatory so 24-bit RGB packed depth never corrupts across carry bits.
                sampler: SamplerDesc::nearest_clamp(),
                label: "sun_shadow_rt",
            })
            .ok()?;
        self.shadow_rt = Some(rt);
        Some(rt)
    }

    fn ensure_postfx_targets(&mut self, w: i32, h: i32) -> Option<PostFxRts> {
        if let Some(pt) = &self.postfx_targets {
            if pt.scene_w == w && pt.scene_h == h {
                return Some(pt.rts());
            }
        }
        if let Some(old) = self.postfx_targets.take() {
            self.gpu.destroy_render_target(old.scene_rt);
            self.gpu.destroy_render_target(old.bloom_a_rt);
            self.gpu.destroy_render_target(old.bloom_b_rt);
            self.gpu.destroy_render_target(old.ssao_depth_rt);
            self.gpu.destroy_render_target(old.ssao_a_rt);
            self.gpu.destroy_render_target(old.ssao_b_rt);
        }
        let bw = (w / 4).max(32);
        let bh = (h / 4).max(32);
        let sw = (w / 2).max(32);
        let sh = (h / 2).max(32);
        let scene_rt = self
            .gpu
            .create_render_target(&RenderTargetDesc {
                width: w as u32,
                height: h as u32,
                with_depth: true,
                sampler: SamplerDesc::linear_clamp(),
                label: "desktop_scene_rt",
            })
            .ok()?;
        let bloom_a_rt = match self.gpu.create_render_target(&RenderTargetDesc {
            width: bw as u32,
            height: bh as u32,
            with_depth: false,
            sampler: SamplerDesc::linear_clamp(),
            label: "desktop_bloom_a",
        }) {
            Ok(rt) => rt,
            Err(_) => {
                self.gpu.destroy_render_target(scene_rt);
                return None;
            }
        };
        let bloom_b_rt = match self.gpu.create_render_target(&RenderTargetDesc {
            width: bw as u32,
            height: bh as u32,
            with_depth: false,
            sampler: SamplerDesc::linear_clamp(),
            label: "desktop_bloom_b",
        }) {
            Ok(rt) => rt,
            Err(_) => {
                self.gpu.destroy_render_target(scene_rt);
                self.gpu.destroy_render_target(bloom_a_rt);
                return None;
            }
        };
        let ssao_depth_rt = match self.gpu.create_render_target(&RenderTargetDesc {
            width: sw as u32,
            height: sh as u32,
            with_depth: true,
            // Nearest filter is mandatory so 16-bit RG packed eye depth never corrupts across carry bits.
            sampler: SamplerDesc::nearest_clamp(),
            label: "desktop_ssao_depth",
        }) {
            Ok(rt) => rt,
            Err(_) => {
                self.gpu.destroy_render_target(scene_rt);
                self.gpu.destroy_render_target(bloom_a_rt);
                self.gpu.destroy_render_target(bloom_b_rt);
                return None;
            }
        };
        let ssao_a_rt = match self.gpu.create_render_target(&RenderTargetDesc {
            width: sw as u32,
            height: sh as u32,
            with_depth: false,
            sampler: SamplerDesc::linear_clamp(),
            label: "desktop_ssao_a",
        }) {
            Ok(rt) => rt,
            Err(_) => {
                self.gpu.destroy_render_target(scene_rt);
                self.gpu.destroy_render_target(bloom_a_rt);
                self.gpu.destroy_render_target(bloom_b_rt);
                self.gpu.destroy_render_target(ssao_depth_rt);
                return None;
            }
        };
        let ssao_b_rt = match self.gpu.create_render_target(&RenderTargetDesc {
            width: sw as u32,
            height: sh as u32,
            with_depth: false,
            sampler: SamplerDesc::linear_clamp(),
            label: "desktop_ssao_b",
        }) {
            Ok(rt) => rt,
            Err(_) => {
                self.gpu.destroy_render_target(scene_rt);
                self.gpu.destroy_render_target(bloom_a_rt);
                self.gpu.destroy_render_target(bloom_b_rt);
                self.gpu.destroy_render_target(ssao_depth_rt);
                self.gpu.destroy_render_target(ssao_a_rt);
                return None;
            }
        };
        let targets = PostFxTargets {
            scene_rt,
            bloom_a_rt,
            bloom_b_rt,
            ssao_depth_rt,
            ssao_a_rt,
            ssao_b_rt,
            scene_w: w,
            scene_h: h,
            bloom_w: bw,
            bloom_h: bh,
            ssao_w: sw,
            ssao_h: sh,
        };
        let rts = targets.rts();
        self.postfx_targets = Some(targets);
        Some(rts)
    }

    fn destroy_desktop_targets(&mut self) {
        if let Some(rt) = self.shadow_rt.take() {
            self.gpu.destroy_render_target(rt);
        }
        if let Some(pt) = self.postfx_targets.take() {
            self.gpu.destroy_render_target(pt.scene_rt);
            self.gpu.destroy_render_target(pt.bloom_a_rt);
            self.gpu.destroy_render_target(pt.bloom_b_rt);
            self.gpu.destroy_render_target(pt.ssao_depth_rt);
            self.gpu.destroy_render_target(pt.ssao_a_rt);
            self.gpu.destroy_render_target(pt.ssao_b_rt);
        }
    }

    fn ensure_skyline_mesh(&mut self, camera: &Camera, hour: f32, env: &MojaveEnvironment) {
        let bearing = compute_lucky38_bearing_deg(camera.pos.x, camera.pos.y);
        let hour_norm = hour.rem_euclid(24.0);
        let (index_count, cached_hour, cached_bearing) = self.skyline_cache;
        let needs_rebuild = index_count == 0
            || (hour_norm - cached_hour).abs() > 0.03
            || (bearing - cached_bearing).abs() > 0.5;
        if !needs_rebuild {
            return;
        }
        let (verts, indices) = build_mojave_skyline_mesh(env, bearing);
        self.gpu.destroy_buffer(self.skyline_vbo);
        self.gpu.destroy_buffer(self.skyline_ebo);
        let (vbo, ebo) = upload_mesh(&mut self.gpu, &verts, &indices);
        self.skyline_vbo = vbo;
        self.skyline_ebo = ebo;
        self.skyline_cache = (indices.len() as u32, hour_norm, bearing);
    }

    pub fn render(
        &mut self,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
    ) -> FrameStats {
        let stats = self.render_into_target(None, camera, width, height, params);
        self.gpu.commit();
        stats
    }

    fn render_into_target(
        &mut self,
        dest: Option<RenderTargetId>,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
    ) -> FrameStats {
        let out_w = width.max(1);
        let out_h = height.max(1);
        let scale = params.render_scale.clamp(0.5, 1.0);
        let use_scaled = scale < 0.995;
        let is_desktop = self.active_tier == RenderTier::Desktop && self.pipelines.desktop.is_some();

        let (world_w, world_h) = if use_scaled {
            (
                ((out_w as f32 * scale).round() as i32).max(64),
                ((out_h as f32 * scale).round() as i32).max(64),
            )
        } else {
            (out_w, out_h)
        };

        // Desktop tier renders 3D world to offscreen `scene_rt` for Bloom + `POSTFX` (`IMGS`/`IMAD`).
        // Handheld tier allocates ZERO extra FBOs when `render_scale >= 0.995`!
        let (world_target, postfx_rts) = if is_desktop {
            if let Some(rts) = self.ensure_postfx_targets(world_w, world_h) {
                (Some(rts.scene_rt), Some(rts))
            } else if use_scaled {
                (self.ensure_scale_target(world_w, world_h).or(dest), None)
            } else {
                (dest, None)
            }
        } else if use_scaled {
            (self.ensure_scale_target(world_w, world_h).or(dest), None)
        } else {
            (dest, None)
        };
        let use_desktop_postfx = postfx_rts.is_some();

        let time_sec = params.time_sec;
        let hour = params.hour;
        let dist_scale = params.draw_dist_scale;
        let aspect = (world_w.max(1) as f32) / (world_h.max(1) as f32);
        let view = camera.view_matrix();
        let proj = camera.proj_matrix(aspect);
        let vp = proj.mul(&view);
        let frustum = Frustum::from_view_proj(&vp);

        let env = params
            .weather_env
            .unwrap_or_else(|| MojaveEnvironment::from_hour(hour));
        let (sun_dir, sun_color, ambient_color, sky_color, ground_color, fog_color, fog_near, fog_far) =
            if self.lighting.is_interior {
                (
                    self.lighting.sun_dir,
                    self.lighting.sun_color,
                    self.lighting.ambient_color,
                    self.lighting.sky_color,
                    self.lighting.ground_color,
                    self.lighting.fog_color,
                    self.lighting.fog_near,
                    self.lighting.fog_far,
                )
            } else {
                let (fn_, ff_) = if self.has_world_lod() {
                    (14_000.0, 260_000.0)
                } else if params.weather_env.is_some() {
                    (env.fog_near, env.fog_far)
                } else {
                    (self.lighting.fog_near, self.lighting.fog_far)
                };
                (
                    env.light_dir,
                    env.sun_color,
                    env.ambient_color,
                    env.sky_mid,
                    env.ground_color,
                    env.fog_color,
                    fn_,
                    ff_,
                )
            };

        let interior_shadow_idx = if is_desktop && self.lighting.is_interior {
            self.select_interior_shadow_light(camera.pos)
        } else {
            None
        };
        self.prev_interior_shadow_light = interior_shadow_idx;

        let mut light_rel_rad = [[0.0f32; 4]; MAX_POINT_LIGHTS];
        let mut light_col_int = [[0.0f32; 4]; MAX_POINT_LIGHTS];
        let mut light_falloff = [[1.0f32; 4]; 2];
        let mut active_lights = self.select_active_lights(
            camera.pos,
            time_sec,
            interior_shadow_idx,
            &mut light_rel_rad,
            &mut light_col_int,
            &mut light_falloff,
        );
        // Inject wrist-anchored Pip-Boy 3000 light, transient muzzle-flash & active explosion point lights!
        let mut pipboy_slot: Option<usize> = None;
        if params.pipboy_light_on {
            let slot = if active_lights < MAX_POINT_LIGHTS {
                let s = active_lights;
                active_lights += 1;
                s
            } else {
                MAX_POINT_LIGHTS - 1
            };
            pipboy_slot = Some(slot);
            let rel = camera
                .right()
                .scale(-10.0)
                .add(camera.forward().scale(14.0))
                .add(camera.up().scale(-10.0));
            light_rel_rad[slot] = [rel.x, rel.y, rel.z, 460.0];
            light_col_int[slot] = [0.72, 1.0, 0.56, 1.25];
            light_falloff[slot / 4][slot % 4] = 1.0;
        }
        if params.viewmodel.muzzle_flash > 0.02 {
            let slot = if active_lights < MAX_POINT_LIGHTS {
                let s = active_lights;
                active_lights += 1;
                s
            } else if pipboy_slot == Some(MAX_POINT_LIGHTS - 1) && MAX_POINT_LIGHTS >= 2 {
                MAX_POINT_LIGHTS - 2
            } else {
                MAX_POINT_LIGHTS - 1
            };
            let (muzzle_world, _) = self.viewmodel_muzzle_and_eject_world(camera, params.viewmodel);
            let rel = muzzle_world.sub(camera.pos);
            light_rel_rad[slot] = [rel.x, rel.y, rel.z, 420.0];
            light_col_int[slot] = [
                1.0,
                0.72,
                0.30,
                2.6 * params.viewmodel.muzzle_flash.clamp(0.0, 1.0),
            ];
            light_falloff[slot / 4][slot % 4] = 1.0;
        }
        if let Some(vfx) = params.vfx {
            for exp in &vfx.explosions {
                if exp.alpha <= 0.02 {
                    continue;
                }
                let slot = if active_lights < MAX_POINT_LIGHTS {
                    let s = active_lights;
                    active_lights += 1;
                    s
                } else {
                    MAX_POINT_LIGHTS - 1
                };
                let rel = exp.pos.sub(camera.pos);
                light_rel_rad[slot] = [rel.x, rel.y, rel.z, (exp.radius * 2.6).max(650.0)];
                light_col_int[slot] = [1.0, 0.56, 0.14, 3.8 * exp.alpha.clamp(0.0, 1.0)];
                light_falloff[slot / 4][slot % 4] = 1.0;
            }
        }

        // Perform all dynamic buffer uploads BEFORE opening any render pass.
        if !self.lighting.is_interior && !self.has_world_lod() {
            self.ensure_skyline_mesh(camera, params.hour, &env);
        }
        // Filter & upload tier-budgeted instanced grass buffers before opening the render pass.
        if self.grass_enabled && !self.grass_patches.is_empty() {
            let max_dist = if is_desktop {
                DESKTOP_GRASS_FADE_DIST
            } else {
                HANDHELD_GRASS_FADE_DIST
            };
            let mut remaining_budget = if is_desktop {
                usize::MAX
            } else {
                HANDHELD_MAX_GRASS_INSTANCES
            };
            for gp in &mut self.grass_patches {
                if remaining_budget == 0 {
                    gp.uploaded_count = 0;
                    continue;
                }
                let cap = if is_desktop { 0 } else { remaining_budget };
                let vis = filter_grass_instances_for_tier(&gp.all_instances, camera.pos, max_dist, cap);
                gp.uploaded_count = vis.len() as u32;
                if !is_desktop {
                    remaining_budget = remaining_budget.saturating_sub(vis.len());
                }
                if !vis.is_empty() {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(
                            vis.as_ptr() as *const u8,
                            vis.len() * size_of::<GrassInstance>(),
                        )
                    };
                    self.gpu.update_buffer(gp.inst_vbo, bytes);
                }
            }
        }
        let vfx_vert_count = if let Some(vfx) = params.vfx {
            if !vfx.tracers.is_empty()
                || !vfx.dynamites.is_empty()
                || !vfx.explosions.is_empty()
                || !vfx.impacts.is_empty()
            {
                let verts = build_world_vfx_vertices(camera.pos, camera.right(), camera.up(), vfx);
                if !verts.is_empty() {
                    self.gpu
                        .update_buffer(self.vfx_vbo, vertex_slice_bytes(&verts));
                }
                verts.len() as u32
            } else {
                0
            }
        } else {
            0
        };
        // Skip 2D HUD `IMAD` quads when Desktop `POSTFX` already applies `IMGS`/`IMAD` offscreen.
        let hud_verts = if let Some(hud_state) = params.hud {
            self.hud
                .prepare_ex(&mut self.gpu, out_w, out_h, hud_state, use_desktop_postfx)
        } else {
            0
        };

        if dest.is_none() {
            self.gpu.resize(out_w as u32, out_h as u32);
        }

        let origin_top_left = self.gpu.caps().origin_top_left;
        let ext_shadows_active = is_desktop && !self.lighting.is_interior && env.sun_dir.z >= 0.08;
        let int_shadows_active =
            is_desktop && self.lighting.is_interior && interior_shadow_idx.is_some();
        let shadow_rt_id = if ext_shadows_active || int_shadows_active {
            self.ensure_shadow_target()
        } else {
            None
        };
        let (light_vp, shadow_tex, shadow_params) = if let Some(srt) = shadow_rt_id {
            if int_shadows_active {
                let l = &self.point_lights[interior_shadow_idx.unwrap()];
                let (lvp, z_far) =
                    compute_interior_spot_shadow_matrix(l.pos, l.radius, &self.point_lights);
                let mode = if origin_top_left { 4.0 } else { 3.0 };
                (
                    lvp,
                    self.gpu.render_target_texture(srt),
                    [mode, 0.00045, z_far, 1.0 / (SHADOW_MAP_RES as f32)],
                )
            } else {
                let lvp = compute_sun_shadow_matrix(camera.pos, env.sun_dir, 1750.0, SHADOW_MAP_RES);
                let mode = if origin_top_left { 2.0 } else { 1.0 };
                (
                    lvp,
                    self.gpu.render_target_texture(srt),
                    [mode, 0.0008, 1700.0, 1.0 / (SHADOW_MAP_RES as f32)],
                )
            }
        } else {
            (Mat4::IDENTITY, self.white_shadow_tex, [0.0; 4])
        };

        let clear_color = if self.lighting.is_interior {
            [fog_color[0], fog_color[1], fog_color[2], 1.0]
        } else {
            [env.sky_top[0], env.sky_top[1], env.sky_top[2], 1.0]
        };

        let world_frame = WorldFrameUniforms {
            view_proj: vp.c,
            light_view_proj: light_vp.c,
            cam_pos: vec3_pad(camera.pos),
            sun_dir: vec3_pad(sun_dir),
            sun_color: rgb_pad(sun_color),
            ambient_color: rgb_pad(ambient_color),
            sky_color: rgb_pad(sky_color),
            ground_color: rgb_pad(ground_color),
            fog_color: rgb_pad(fog_color),
            fog_params: [fog_near, fog_far, active_lights as f32, 0.0],
            shadow_params,
            light_rel_rad,
            light_col_int,
            light_falloff,
        };

        let mut stats = FrameStats {
            active_point_lights: active_lights,
            ..Default::default()
        };
        let modal_open = matches!(
            params.hud.map(|h| &h.overlay),
            Some(
                UiOverlay::MainMenu(_)
                    | UiOverlay::IntroCinematic(_)
                    | UiOverlay::Dialogue(_)
                    | UiOverlay::CharGen(_)
                    | UiOverlay::LevelUp(_)
                    | UiOverlay::PipBoy(_)
                    | UiOverlay::Loot(_)
                    | UiOverlay::Pickpocket(_)
                    | UiOverlay::Barter(_)
                    | UiOverlay::Lockpick(_)
                    | UiOverlay::Terminal(_)
                    | UiOverlay::Craft(_)
                    | UiOverlay::Pause(_)
                    | UiOverlay::SaveLoad(_)
                    | UiOverlay::Settings(_)
                    | UiOverlay::Death(_)
                    | UiOverlay::Ending(_)
                    | UiOverlay::Loading(_)
            )
        );
        let scaled_blit = !use_desktop_postfx && world_target != dest;
        let scale_tex = if scaled_blit {
            self.scale_target
                .as_ref()
                .map(|st| self.gpu.render_target_texture(st.rt))
        } else {
            None
        };

        // Pass 0 (Desktop-only, sunlit exteriors): texel-snapped sun shadow depth map.
        if let (Some(srt), Some(dp)) = (shadow_rt_id, self.pipelines.desktop) {
            let shadow_frustum = Frustum::from_view_proj(&light_vp);
            let batches = &self.batches;
            let actors = &self.actors;
            let player_actor = self.player_actor.as_ref();
            let player_pose = self.player_actor_pose.as_ref();
            let world_items = &self.world_items;
            let swing_doors = &self.swing_doors;

            let mut pass = self
                .gpu
                .begin_pass(Some(srt), PassAction::clear([1.0, 1.0, 1.0, 1.0]));
            pass.set_viewport(0, 0, SHADOW_MAP_RES as i32, SHADOW_MAP_RES as i32);

            for b in batches {
                if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                    continue;
                }
                if !shadow_frustum.intersects_aabb(&b.aabb) {
                    continue;
                }
                match b.alpha_mode {
                    AlphaMode::Opaque => {
                        record_shadow_batch(&mut pass, dp.shadow_opaque, b, &light_vp, b.model_matrix().c, 0.0, false);
                    }
                    AlphaMode::AlphaTest(t) => {
                        record_shadow_batch(&mut pass, dp.shadow_alpha, b, &light_vp, b.model_matrix().c, t as f32 / 255.0, true);
                    }
                    _ => {}
                }
            }
            for it in world_items {
                if params.hidden_refs.contains(&it.form_id) || !shadow_frustum.intersects_aabb(&it.aabb) {
                    continue;
                }
                for b in &it.batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        record_shadow_batch(&mut pass, dp.shadow_opaque, b, &light_vp, Mat4::IDENTITY.c, 0.0, false);
                    }
                }
            }
            for (di, door) in swing_doors.iter().enumerate() {
                if door.parts.is_empty() || !shadow_frustum.intersects_aabb(&door.aabb) {
                    continue;
                }
                let prog = params.swing_door_progress.get(di).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                for part in &door.parts {
                    let local_xf = lerp_transform_smooth(&part.closed_local, &part.open_local, prog);
                    let world_xf = door.base_xform.combine(&part.parent_xform).combine(&local_xf);
                    let m = Mat4::from_transform(&world_xf);
                    for b in &part.batches {
                        if matches!(b.alpha_mode, AlphaMode::Opaque) {
                            record_shadow_batch(&mut pass, dp.shadow_opaque, b, &light_vp, m.c, 0.0, false);
                        }
                    }
                }
            }
            for (i, a) in actors.iter().enumerate() {
                let (model, aabb) = if let Some(pose) = params.actor_poses.get(i) {
                    if !pose.visible {
                        continue;
                    }
                    (actor_pose_model_matrix(a, pose, time_sec), pose.world_aabb)
                } else {
                    (actor_idle_model_matrix(a, time_sec), a.aabb)
                };
                if !shadow_frustum.intersects_aabb(&aabb) {
                    continue;
                }
                record_actor_shadow(&mut pass, dp, a, &light_vp, model.c);
            }
            if let (Some(pa), Some(ppose)) = (player_actor, player_pose) {
                if ppose.visible && shadow_frustum.intersects_aabb(&ppose.world_aabb) {
                    let m = actor_pose_model_matrix(pa, ppose, time_sec);
                    record_actor_shadow(&mut pass, dp, pa, &light_vp, m.c);
                }
            }
        }

        // Pass 0b & 0c (Desktop-only): Half-res Linear-Depth+Normal Prepass + SSAO + Bilateral Blur.
        // Runs before Pass 1 so `water.wgsl` can read `ssao_depth_rt` for soft shoreline depth & foam.
        if let (Some(rts), Some(dp)) = (postfx_rts, self.pipelines.desktop) {
            let dp_frame = DepthFrameUniforms {
                view_proj: vp.c,
                view: view.c,
                params: [SSAO_MAX_DEPTH, 0.0, 0.0, 0.0],
            };
            {
                let batches = &self.batches;
                let actors = &self.actors;
                let player_actor = self.player_actor.as_ref();
                let player_pose = self.player_actor_pose.as_ref();
                let world_items = &self.world_items;
                let swing_doors = &self.swing_doors;
                let viewmodel = self.viewmodel.as_ref();
                let viewmodel_hands = self.viewmodel_hands.as_deref();

                let mut pass = self
                    .gpu
                    .begin_pass(Some(rts.ssao_depth_rt), PassAction::clear([1.0, 1.0, 0.5, 0.5]));
                pass.set_viewport(0, 0, rts.ssao_w, rts.ssao_h);
                pass.set_uniform(0, &dp_frame);

                for b in batches {
                    if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                        continue;
                    }
                    if !matches!(b.alpha_mode, AlphaMode::Opaque) {
                        continue;
                    }
                    if !frustum.intersects_aabb(&b.aabb)
                        || should_distance_cull(camera.pos, &b.aabb, b.max_draw_dist, dist_scale)
                    {
                        continue;
                    }
                    record_depth_batch(
                        &mut pass,
                        dp.depth_prepass_static[b.double_sided as usize],
                        b,
                        b.model_matrix().c,
                        0.0,
                    );
                }
                for it in world_items {
                    if params.hidden_refs.contains(&it.form_id)
                        || !frustum.intersects_aabb(&it.aabb)
                    {
                        continue;
                    }
                    for b in &it.batches {
                        if matches!(b.alpha_mode, AlphaMode::Opaque) {
                            record_depth_batch(
                                &mut pass,
                                dp.depth_prepass_static[b.double_sided as usize],
                                b,
                                Mat4::IDENTITY.c,
                                0.0,
                            );
                        }
                    }
                }
                for (di, door) in swing_doors.iter().enumerate() {
                    if door.parts.is_empty() || !frustum.intersects_aabb(&door.aabb) {
                        continue;
                    }
                    let prog = params
                        .swing_door_progress
                        .get(di)
                        .copied()
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0);
                    for part in &door.parts {
                        let local_xf =
                            lerp_transform_smooth(&part.closed_local, &part.open_local, prog);
                        let world_xf = door
                            .base_xform
                            .combine(&part.parent_xform)
                            .combine(&local_xf);
                        let m = Mat4::from_transform(&world_xf);
                        for b in &part.batches {
                            if matches!(b.alpha_mode, AlphaMode::Opaque) {
                                record_depth_batch(
                                    &mut pass,
                                    dp.depth_prepass_static[b.double_sided as usize],
                                    b,
                                    m.c,
                                    0.0,
                                );
                            }
                        }
                    }
                }
                for (i, a) in actors.iter().enumerate() {
                    let (model, aabb) = if let Some(pose) = params.actor_poses.get(i) {
                        if !pose.visible {
                            continue;
                        }
                        (actor_pose_model_matrix(a, pose, time_sec), pose.world_aabb)
                    } else {
                        (actor_idle_model_matrix(a, time_sec), a.aabb)
                    };
                    if frustum.intersects_aabb(&aabb) {
                        record_actor_depth(&mut pass, dp, a, model.c);
                    }
                }
                if let (Some(pa), Some(ppose)) = (player_actor, player_pose) {
                    if ppose.visible && frustum.intersects_aabb(&ppose.world_aabb) {
                        let m = actor_pose_model_matrix(pa, ppose, time_sec);
                        record_actor_depth(&mut pass, dp, pa, m.c);
                    }
                }

                // Stamp 1st-person viewmodel hands & weapon with `d = 0.0` sentinel so SSAO never
                // creates dark halos on or around foreground arms/weapons.
                if !modal_open
                    && !params.viewmodel.hidden
                    && (viewmodel.is_some()
                        || (params.viewmodel.draw_hands && viewmodel_hands.is_some()))
                {
                    record_viewmodel_depth_sentinel(
                        &mut pass,
                        dp,
                        viewmodel,
                        if params.viewmodel.draw_hands {
                            viewmodel_hands
                        } else {
                            None
                        },
                        camera,
                        aspect,
                        &view,
                        params.viewmodel,
                    );
                }
            }

            let ssao_depth_tex = self.gpu.render_target_texture(rts.ssao_depth_rt);
            let ssao_a_tex = self.gpu.render_target_texture(rts.ssao_a_rt);
            let ssao_b_tex = self.gpu.render_target_texture(rts.ssao_b_rt);
            let otl = if origin_top_left { 1.0 } else { 0.0 };
            let tan_half = (0.5 * camera.fov_y_deg.to_radians()).tan();
            let dont_care_color = PassAction {
                color_load: LoadOp::DontCare,
                color_store: StoreOp::Store,
                depth_load: LoadOp::DontCare,
                depth_store: StoreOp::DontCare,
            };

            let ssao_u = SsaoUniforms {
                proj_flags: [tan_half * aspect, tan_half, otl, SSAO_MAX_DEPTH],
                params: [
                    1.0 / (rts.ssao_w as f32),
                    1.0 / (rts.ssao_h as f32),
                    26.0,
                    1.25,
                ],
                blur_fade: [0.0, 0.0, 18.0, 1400.0],
                extra: [2200.0, 1.2, 0.0, 0.0],
            };
            {
                let mut pass = self.gpu.begin_pass(Some(rts.ssao_a_rt), dont_care_color);
                pass.set_viewport(0, 0, rts.ssao_w, rts.ssao_h);
                pass.set_pipeline(dp.ssao_compute);
                pass.set_uniform(0, &ssao_u);
                pass.set_bindings(&Bindings {
                    textures: &[ssao_depth_tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
            }
            let blur_h = SsaoUniforms {
                blur_fade: [1.0, 0.0, 18.0, 1400.0],
                ..ssao_u
            };
            {
                let mut pass = self.gpu.begin_pass(Some(rts.ssao_b_rt), dont_care_color);
                pass.set_viewport(0, 0, rts.ssao_w, rts.ssao_h);
                pass.set_pipeline(dp.ssao_blur);
                pass.set_uniform(0, &blur_h);
                pass.set_bindings(&Bindings {
                    textures: &[ssao_depth_tex, ssao_a_tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
            }
            let blur_v = SsaoUniforms {
                blur_fade: [0.0, 1.0, 18.0, 1400.0],
                ..ssao_u
            };
            {
                let mut pass = self.gpu.begin_pass(Some(rts.ssao_a_rt), dont_care_color);
                pass.set_viewport(0, 0, rts.ssao_w, rts.ssao_h);
                pass.set_pipeline(dp.ssao_blur);
                pass.set_uniform(0, &blur_v);
                pass.set_bindings(&Bindings {
                    textures: &[ssao_depth_tex, ssao_b_tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
            }
        }

        // Pass 1: 3D world (plus native-res HUD in the same pass on Handheld when render_scale == 1.0).
        {
            let water_depth_tex = postfx_rts
                .map(|rts| self.gpu.render_target_texture(rts.ssao_depth_rt))
                .unwrap_or(self.white_tex);
            let water_has_depth = postfx_rts.is_some();
            let pipelines = self.pipelines;
            let white_tex = self.white_tex;
            let missing_tex = self.missing_tex;
            let flat_normal_tex = self.flat_normal_tex;
            let black_tex = self.black_tex;
            let white_shadow_tex = self.white_shadow_tex;
            let water_noise_tex = self.water_noise_tex;
            let water_style = &self.water_style;
            let vfx_vbo = self.vfx_vbo;
            let decal_vbo = self.decal_vbo;
            let decal_draws = &self.decal_draws;
            let particle_quad_vbo = self.particle_quad_vbo;
            let particle_quad_ebo = self.particle_quad_ebo;
            let particle_draws = &self.particle_draws;
            let grass_enabled = self.grass_enabled;
            let grass_patches = &self.grass_patches;
            let skyline_vbo = self.skyline_vbo;
            let skyline_ebo = self.skyline_ebo;
            let skyline_indices = self.skyline_cache.0;
            let is_interior = self.lighting.is_interior;
            let water_fog = (fog_near, fog_far);
            let batches = &self.batches;
            let actors = &self.actors;
            let world_items = &self.world_items;
            let swing_doors = &self.swing_doors;
            let dynamic_mesh_cache = &self.dynamic_mesh_cache;
            let fallback_gib_batches = &self.fallback_gib_batches;
            let fallback_casing_batches = &self.fallback_casing_batches;
            let viewmodel = self.viewmodel.as_ref();
            let viewmodel_hands = self.viewmodel_hands.as_deref();
            let water = self.water.as_ref();
            let lod_tiles = &self.lod_tiles;
            let lod_order = &self.lod_order;
            let lod_textures = &self.lod_textures;
            let hud = &self.hud;

            let mut visible_actors: Vec<(&GpuActorGroup, Mat4, Aabb, EfshDrawOverlay)> = actors
                .iter()
                .enumerate()
                .filter_map(|(i, a)| {
                    let (model, aabb) = if let Some(pose) = params.actor_poses.get(i) {
                        if !pose.visible {
                            return None;
                        }
                        (actor_pose_model_matrix(a, pose, time_sec), pose.world_aabb)
                    } else {
                        (actor_idle_model_matrix(a, time_sec), a.aabb)
                    };
                    if frustum.intersects_aabb(&aabb) {
                        let efsh = params.actor_efsh.get(i).copied().unwrap_or_default();
                        Some((a, model, aabb, efsh))
                    } else {
                        None
                    }
                })
                .collect();
            if let (Some(pa), Some(ppose)) = (self.player_actor.as_ref(), self.player_actor_pose.as_ref()) {
                if ppose.visible {
                    visible_actors.push((
                        pa,
                        actor_pose_model_matrix(pa, ppose, time_sec),
                        ppose.world_aabb,
                        params.player_efsh.unwrap_or_default(),
                    ));
                }
            }

            let mut visible_swing_doors: Vec<(&[GpuBatch], Mat4, Aabb)> = Vec::new();
            for (di, door) in swing_doors.iter().enumerate() {
                if door.parts.is_empty() {
                    continue;
                }
                if !frustum.intersects_aabb(&door.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                let prog = params
                    .swing_door_progress
                    .get(di)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                for part in &door.parts {
                    let local_xf =
                        lerp_transform_smooth(&part.closed_local, &part.open_local, prog);
                    let world_xf = door
                        .base_xform
                        .combine(&part.parent_xform)
                        .combine(&local_xf);
                    visible_swing_doors.push((
                        part.batches.as_slice(),
                        Mat4::from_transform(&world_xf),
                        door.aabb,
                    ));
                }
            }

            let mut visible_dynamic_props: Vec<(&[GpuBatch], Mat4, Aabb)> = Vec::new();
            for prop in params.dynamic_props {
                if prop.scale <= 0.01 {
                    continue;
                }
                let half = if prop.is_casing { 3.0 } else { 14.0 * prop.scale };
                let world_aabb = Aabb {
                    min: prop.pos.sub(Vec3::new(half, half, half)),
                    max: prop.pos.add(Vec3::new(half, half, half)),
                };
                if !frustum.intersects_aabb(&world_aabb) {
                    continue;
                }
                let slice: &[GpuBatch] = if prop.is_casing {
                    fallback_casing_batches.as_slice()
                } else {
                    let norm = if prop.model_path.is_empty() {
                        String::new()
                    } else {
                        normalize_vfs_path(&prop.model_path)
                    };
                    dynamic_mesh_cache
                        .get(&norm)
                        .filter(|v| !v.is_empty())
                        .map(|v| v.as_slice())
                        .unwrap_or_else(|| fallback_gib_batches.as_slice())
                };
                if slice.is_empty() {
                    continue;
                }
                let rot = Mat3::from_axis_angle(Vec3::Z, prop.rot_euler.z)
                    .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, prop.rot_euler.y))
                    .mul_mat3(&Mat3::from_axis_angle(Vec3::X, prop.rot_euler.x));
                let model = Mat4::from_transform(&Transform {
                    translation: prop.pos,
                    rotation: rot,
                    scale: prop.scale,
                });
                visible_dynamic_props.push((slice, model, world_aabb));
            }

            let visible_items: Vec<&GpuWorldItem> = world_items
                .iter()
                .filter(|it| {
                    if params.hidden_refs.contains(&it.form_id) {
                        return false;
                    }
                    if !frustum.intersects_aabb(&it.aabb) {
                        stats.culled_batches += 1;
                        return false;
                    }
                    if let Some(first) = it.batches.first() {
                        let effective_max = if first.max_draw_dist > 0.0 {
                            first.max_draw_dist
                        } else if it.aabb.max.sub(it.aabb.min).length_sq() < 64.0 * 64.0 {
                            750.0
                        } else {
                            0.0
                        };
                        if should_distance_cull(camera.pos, &it.aabb, effective_max, dist_scale) {
                            stats.dist_culled_batches += 1;
                            return false;
                        }
                    }
                    true
                })
                .collect();

            let mut pass = self
                .gpu
                .begin_pass(world_target, PassAction::clear(clear_color));
            pass.set_viewport(0, 0, world_w, world_h);

            // Sky pass + Real 2-pass World LOD (or procedural Mojave horizon skyline fallback).
            if !is_interior {
                record_sky(&mut pass, pipelines.sky, camera, aspect, &env, time_sec, is_desktop);
                if !lod_tiles.is_empty() {
                    record_world_lod(
                        &mut pass,
                        pipelines.opaque[1],
                        camera,
                        aspect,
                        &env,
                        fog_color,
                        lod_tiles,
                        lod_order,
                        lod_textures,
                        missing_tex,
                        flat_normal_tex,
                        black_tex,
                        white_shadow_tex,
                        is_desktop,
                        &mut stats,
                    );
                } else if skyline_indices > 0 {
                    record_mojave_skyline(
                        &mut pass,
                        pipelines.skyline,
                        skyline_vbo,
                        skyline_ebo,
                        skyline_indices,
                        white_tex,
                        flat_normal_tex,
                        black_tex,
                        white_shadow_tex,
                        is_desktop,
                        camera,
                        aspect,
                        &mut stats,
                    );
                }
            }

            // Shared per-frame lighting/fog/shadow UBO for Passes 1-3 (opaque, alpha, & skinned).
            pass.set_uniform(0, &world_frame);

            let no_efsh = EfshDrawOverlay::default();

            // Pass 1: Opaque world + loose items + opaque actors (zero `discard` -> Early-Z).
            for b in batches {
                if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                    continue;
                }
                if !matches!(b.alpha_mode, AlphaMode::Opaque) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                if should_distance_cull(camera.pos, &b.aabb, b.max_draw_dist, dist_scale) {
                    stats.dist_culled_batches += 1;
                    continue;
                }
                record_batch(
                    &mut pass,
                    pipelines.opaque[b.double_sided as usize],
                    b,
                    b.model_matrix().c,
                    0.0,
                    shadow_tex,
                    is_desktop,
                    no_efsh,
                    &mut stats,
                );
            }
            for item in &visible_items {
                for b in &item.batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        record_batch(
                            &mut pass,
                            pipelines.opaque[b.double_sided as usize],
                            b,
                            Mat4::IDENTITY.c,
                            0.0,
                            shadow_tex,
                            is_desktop,
                            no_efsh,
                            &mut stats,
                        );
                    }
                }
            }
            for (actor, model, _, efsh) in &visible_actors {
                for (bi, b) in actor.batches.iter().enumerate() {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        record_actor_batch(
                            &mut pass,
                            pipelines,
                            actor,
                            bi,
                            b,
                            model.c,
                            0.0,
                            shadow_tex,
                            is_desktop,
                            *efsh,
                            &mut stats,
                        );
                    }
                }
            }
            for (door_batches, model, _) in &visible_swing_doors {
                for b in *door_batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        record_batch(
                            &mut pass,
                            pipelines.opaque[b.double_sided as usize],
                            b,
                            model.c,
                            0.0,
                            shadow_tex,
                            is_desktop,
                            no_efsh,
                            &mut stats,
                        );
                    }
                }
            }
            for (prop_batches, model, _) in &visible_dynamic_props {
                for b in *prop_batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        record_batch(
                            &mut pass,
                            pipelines.opaque[b.double_sided as usize],
                            b,
                            model.c,
                            0.0,
                            shadow_tex,
                            is_desktop,
                            no_efsh,
                            &mut stats,
                        );
                    }
                }
            }

            // Pass 2: Terrain alpha splats
            for b in batches {
                if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                    continue;
                }
                if !matches!(b.alpha_mode, AlphaMode::TerrainSplat) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                record_batch(
                    &mut pass,
                    pipelines.splat[b.double_sided as usize],
                    b,
                    b.model_matrix().c,
                    0.004,
                    shadow_tex,
                    is_desktop,
                    no_efsh,
                    &mut stats,
                );
            }

            // Pass 3: Alpha-tested cutouts (foliage, fences, grates, items, actor hair/beards)
            for b in batches {
                if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                    continue;
                }
                let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                    continue;
                };
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                if should_distance_cull(camera.pos, &b.aabb, b.max_draw_dist, dist_scale) {
                    stats.dist_culled_batches += 1;
                    continue;
                }
                record_batch(
                    &mut pass,
                    pipelines.alpha_test[b.double_sided as usize],
                    b,
                    b.model_matrix().c,
                    thresh as f32 / 255.0,
                    shadow_tex,
                    is_desktop,
                    no_efsh,
                    &mut stats,
                );
            }
            for item in &visible_items {
                for b in &item.batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    record_batch(
                        &mut pass,
                        pipelines.alpha_test[b.double_sided as usize],
                        b,
                        Mat4::IDENTITY.c,
                        thresh as f32 / 255.0,
                        shadow_tex,
                        is_desktop,
                        no_efsh,
                        &mut stats,
                    );
                }
            }
            for (actor, model, _, efsh) in &visible_actors {
                for (bi, b) in actor.batches.iter().enumerate() {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    record_actor_batch(
                        &mut pass,
                        pipelines,
                        actor,
                        bi,
                        b,
                        model.c,
                        thresh as f32 / 255.0,
                        shadow_tex,
                        is_desktop,
                        *efsh,
                        &mut stats,
                    );
                }
            }
            for (door_batches, model, _) in &visible_swing_doors {
                for b in *door_batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    record_batch(
                        &mut pass,
                        pipelines.alpha_test[b.double_sided as usize],
                        b,
                        model.c,
                        thresh as f32 / 255.0,
                        shadow_tex,
                        is_desktop,
                        no_efsh,
                        &mut stats,
                    );
                }
            }
            for (prop_batches, model, _) in &visible_dynamic_props {
                for b in *prop_batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    record_batch(
                        &mut pass,
                        pipelines.alpha_test[b.double_sided as usize],
                        b,
                        model.c,
                        thresh as f32 / 255.0,
                        shadow_tex,
                        is_desktop,
                        no_efsh,
                        &mut stats,
                    );
                }
            }

            // Pass 3b: Hardware-instanced `GRAS` alpha-cutout grass (dedicated pipeline, 0 discard in opaque!)
            if grass_enabled && !grass_patches.is_empty() {
                let (fade_start, fade_end) = if is_desktop {
                    (DESKTOP_GRASS_FADE_DIST * 0.72, DESKTOP_GRASS_FADE_DIST)
                } else {
                    (HANDHELD_GRASS_FADE_DIST * 0.68, HANDHELD_GRASS_FADE_DIST)
                };
                pass.set_pipeline(pipelines.grass);
                pass.set_uniform(0, &world_frame);
                for gp in grass_patches {
                    if gp.uploaded_count == 0 {
                        continue;
                    }
                    let wave_freq = (std::f32::consts::TAU / gp.wave_period.max(2.0)).clamp(0.4, 3.5);
                    let gu = GrassDrawUniforms {
                        params: [time_sec, wave_freq, fade_start, fade_end],
                    };
                    pass.set_uniform(1, &gu);
                    for b in &gp.batches {
                        if b.index_count == 0 {
                            continue;
                        }
                        pass.set_bindings(&Bindings {
                            vertex_buffers: &[b.vbo, gp.inst_vbo],
                            index_buffer: Some((b.ebo, IndexType::U32, 0)),
                            textures: &[b.texture],
                            ..Default::default()
                        });
                        pass.draw_indexed(0, b.index_count, gp.uploaded_count);
                        stats.draw_calls += 1;
                        stats.triangles +=
                            ((b.index_count as usize) / 3) * (gp.uploaded_count as usize);
                        stats.grass_instances_drawn += gp.uploaded_count as usize;
                    }
                }
            }

            // Pass 4a: Persistent Surface Decals (`IPCT`/`IPDS` + `TXST`, PolygonOffset(-2,-2), LESS_READ, ALPHA)
            if !decal_draws.is_empty() {
                let draw_u = WorldDrawUniforms::simple(Mat4::IDENTITY.c, 0.02, false);
                pass.set_pipeline(pipelines.decal);
                pass.set_uniform(0, &world_frame);
                pass.set_uniform(1, &draw_u);
                for dd in decal_draws {
                    if dd.vertex_count == 0 {
                        continue;
                    }
                    let tex_slots: &[TextureId] = if is_desktop {
                        &[dd.texture, flat_normal_tex, black_tex, shadow_tex]
                    } else {
                        &[dd.texture]
                    };
                    pass.set_bindings(&Bindings {
                        vertex_buffers: &[decal_vbo],
                        textures: tex_slots,
                        ..Default::default()
                    });
                    pass.draw(dd.first_vertex, dd.vertex_count, 1);
                    stats.draw_calls += 1;
                    stats.triangles += (dd.vertex_count as usize) / 3;
                    stats.decals_drawn += (dd.vertex_count as usize) / 6;
                }
            }

            // Pass 4: Data-driven WATR water surface
            if let Some(w) = water {
                record_water(
                    &mut pass,
                    pipelines.water,
                    w,
                    water_noise_tex,
                    water_depth_tex,
                    water_has_depth,
                    origin_top_left,
                    water_style,
                    &vp,
                    camera.pos,
                    time_sec,
                    sun_dir,
                    sun_color,
                    sky_color,
                    fog_color,
                    water_fog,
                    &mut stats,
                );
                pass.set_uniform(0, &world_frame);
            }

            // Pass 5: Alpha-blended & additive transparent geometry (sorted back-to-front)
            enum BlendItem<'b> {
                Static(&'b GpuBatch, Option<Mat4>),
                Actor(&'b GpuActorGroup, usize, &'b GpuBatch, Mat4, EfshDrawOverlay),
            }
            let mut blended: Vec<(f32, BlendItem<'_>)> = Vec::new();
            for b in batches {
                if b.visibility_ref != 0 && params.hidden_refs.contains(&b.visibility_ref) {
                    continue;
                }
                if !matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                if should_distance_cull(camera.pos, &b.aabb, b.max_draw_dist, dist_scale) {
                    stats.dist_culled_batches += 1;
                    continue;
                }
                let d2 = b.aabb.center().sub(camera.pos).length_sq();
                blended.push((d2, BlendItem::Static(b, b.motion.as_ref().map(|anim| anim.matrix))));
            }
            for item in &visible_items {
                let d2 = item.aabb.center().sub(camera.pos).length_sq();
                for b in &item.batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, BlendItem::Static(b, None)));
                    }
                }
            }
            for (actor, model, aabb, efsh) in &visible_actors {
                let d2 = aabb.center().sub(camera.pos).length_sq();
                for (bi, b) in actor.batches.iter().enumerate() {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, BlendItem::Actor(actor, bi, b, *model, *efsh)));
                    }
                }
            }
            for (door_batches, model, aabb) in &visible_swing_doors {
                let d2 = aabb.center().sub(camera.pos).length_sq();
                for b in *door_batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, BlendItem::Static(b, Some(*model))));
                    }
                }
            }
            for (prop_batches, model, aabb) in &visible_dynamic_props {
                let d2 = aabb.center().sub(camera.pos).length_sq();
                for b in *prop_batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, BlendItem::Static(b, Some(*model))));
                    }
                }
            }
            blended.sort_by(|a, b| b.0.total_cmp(&a.0));

            for (_, item) in blended {
                match item {
                    BlendItem::Static(b, model_opt) => {
                        let pipe = if matches!(b.alpha_mode, AlphaMode::Additive) {
                            pipelines.additive[b.double_sided as usize]
                        } else {
                            pipelines.alpha_blend[b.double_sided as usize]
                        };
                        let m = model_opt.unwrap_or(Mat4::IDENTITY);
                        record_batch(
                            &mut pass,
                            pipe,
                            b,
                            m.c,
                            0.01,
                            shadow_tex,
                            is_desktop,
                            no_efsh,
                            &mut stats,
                        );
                    }
                    BlendItem::Actor(actor, bi, b, model, efsh) => {
                        record_actor_batch(
                            &mut pass,
                            pipelines,
                            actor,
                            bi,
                            b,
                            model.c,
                            0.01,
                            shadow_tex,
                            is_desktop,
                            efsh,
                            &mut stats,
                        );
                    }
                }
            }

            // Pass 5b: Single-draw-call 3D World VFX (tracers, muzzle flashes, dynamite, fireballs)
            if vfx_vert_count > 0 {
                let draw_u = WorldDrawUniforms::simple(Mat4::IDENTITY.c, 0.0, true);
                let tex_slots: &[TextureId] = if is_desktop {
                    &[white_tex, flat_normal_tex, black_tex, white_shadow_tex]
                } else {
                    &[white_tex]
                };
                pass.set_pipeline(pipelines.alpha_blend[1]);
                pass.set_uniform(1, &draw_u);
                pass.set_bindings(&Bindings {
                    vertex_buffers: &[vfx_vbo],
                    textures: tex_slots,
                    ..Default::default()
                });
                pass.draw(0, vfx_vert_count, 1);
                stats.draw_calls += 1;
                stats.triangles += (vfx_vert_count as usize) / 3;
            }

            // Pass 5c: GPU-instanced `NiPSys` / `ADDN` / combat billboard particles (alpha & additive)
            if !particle_draws.is_empty() {
                let cam_r = camera.right();
                let cam_u = camera.up();
                for pd in particle_draws {
                    if pd.instance_count == 0 {
                        continue;
                    }
                    let pu = ParticleFrameUniforms {
                        view_proj: vp.c,
                        cam_right: [cam_r.x, cam_r.y, cam_r.z, 0.0],
                        cam_up: [cam_u.x, cam_u.y, cam_u.z, 0.0],
                        cam_pos_flags: [
                            camera.pos.x,
                            camera.pos.y,
                            camera.pos.z,
                            if pd.has_tex { 1.0 } else { 0.0 },
                        ],
                        fog_color: [fog_color[0], fog_color[1], fog_color[2], 1.0],
                        fog_params: [fog_near, fog_far, 0.0, 0.0],
                    };
                    pass.set_pipeline(if pd.additive {
                        pipelines.particle_additive
                    } else {
                        pipelines.particle_alpha
                    });
                    pass.set_uniform(0, &pu);
                    pass.set_bindings(&Bindings {
                        vertex_buffers: &[particle_quad_vbo, pd.inst_vbo],
                        index_buffer: Some((particle_quad_ebo, IndexType::U32, 0)),
                        textures: &[pd.texture],
                        ..Default::default()
                    });
                    pass.draw_indexed(0, 6, pd.instance_count);
                    stats.draw_calls += 1;
                    stats.triangles += 2 * (pd.instance_count as usize);
                    stats.particles_drawn += pd.instance_count as usize;
                }
                pass.set_uniform(0, &world_frame);
            }

            // Pass 6: First-Person Skinned Arms + Pip-Boy 3000 + Bone-Aligned Weapon Viewmodel
            if !modal_open
                && !params.viewmodel.hidden
                && (viewmodel.is_some()
                    || (params.viewmodel.draw_hands && viewmodel_hands.is_some()))
            {
                record_viewmodel(
                    &mut pass,
                    pipelines,
                    viewmodel,
                    if params.viewmodel.draw_hands {
                        viewmodel_hands
                    } else {
                        None
                    },
                    camera,
                    aspect,
                    params.viewmodel,
                    &world_frame,
                    white_shadow_tex,
                    is_desktop,
                    &mut stats,
                );
            }

            if !use_desktop_postfx && !scaled_blit && hud_verts > 0 {
                pass.set_viewport(0, 0, out_w, out_h);
                hud.draw_prepared(&mut pass, hud_verts, out_w, out_h);
                stats.draw_calls += 1;
            }
        }

        // Desktop-only offscreen Bloom + Post-FX (`FXAA`/`RCAS`/`SSAO`/`IMGS`/`IMAD` + ACES) + native-res HUD.
        if let (Some(rts), Some(dp)) = (postfx_rts, self.pipelines.desktop) {
            let scene_tex = self.gpu.render_target_texture(rts.scene_rt);
            let bloom_a_tex = self.gpu.render_target_texture(rts.bloom_a_rt);
            let bloom_b_tex = self.gpu.render_target_texture(rts.bloom_b_rt);
            let ssao_a_tex = self.gpu.render_target_texture(rts.ssao_a_rt);
            let bloom_a_rt = rts.bloom_a_rt;
            let bloom_b_rt = rts.bloom_b_rt;
            let bw = rts.bloom_w;
            let bh = rts.bloom_h;
            let otl = if origin_top_left { 1.0 } else { 0.0 };

            let pfx = params.post_fx.unwrap_or_else(|| {
                let mut d = PostFxParams::default();
                if let Some(hs) = params.hud {
                    d.imad_fade_rgba = hs.imad_fade_rgba;
                    d.imad_tint_rgba = hs.imad_tint_rgba;
                    d.vignette_strength = hs.imad_vignette_alpha;
                    d.splatter_alpha = hs.imad_splatter_alpha;
                }
                d
            });
            // Strip neon & lamps pop vibrantly at night; daytime desert gets subtle specular/sky bloom.
            let bloom_threshold = if !self.lighting.is_interior && env.night_factor > 0.45 {
                0.50
            } else {
                0.78
            };
            let bloom_intensity = if !self.lighting.is_interior && env.night_factor > 0.45 {
                1.85
            } else {
                0.95
            };

            let dont_care_color = PassAction {
                color_load: LoadOp::DontCare,
                color_store: StoreOp::Store,
                depth_load: LoadOp::DontCare,
                depth_store: StoreOp::DontCare,
            };

            // Pass 2a: Quarter-res bright extract (`scene_rt -> bloom_a_rt`)
            {
                let u = BloomUniforms {
                    params: [
                        1.0 / (world_w as f32),
                        1.0 / (world_h as f32),
                        bloom_threshold,
                        0.18,
                    ],
                    dir_flags: [0.0, 0.0, otl, bloom_intensity],
                };
                let mut pass = self.gpu.begin_pass(Some(bloom_a_rt), dont_care_color);
                pass.set_viewport(0, 0, bw, bh);
                pass.set_pipeline(dp.bloom_extract);
                pass.set_uniform(0, &u);
                pass.set_bindings(&Bindings {
                    textures: &[scene_tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
            }

            // Pass 2b/2c: Two-stage separable Gaussian blur (`bloom_a_rt <-> bloom_b_rt`) for wide soft neon halo.
            for radius in [1.15f32, 2.35f32] {
                let u_h = BloomUniforms {
                    params: [1.0 / (bw as f32), 1.0 / (bh as f32), 0.0, 0.0],
                    dir_flags: [radius, 0.0, otl, 1.0],
                };
                {
                    let mut pass = self.gpu.begin_pass(Some(bloom_b_rt), dont_care_color);
                    pass.set_viewport(0, 0, bw, bh);
                    pass.set_pipeline(dp.bloom_blur);
                    pass.set_uniform(0, &u_h);
                    pass.set_bindings(&Bindings {
                        textures: &[bloom_a_tex],
                        ..Default::default()
                    });
                    pass.draw(0, 3, 1);
                }
                let u_v = BloomUniforms {
                    params: [1.0 / (bw as f32), 1.0 / (bh as f32), 0.0, 0.0],
                    dir_flags: [0.0, radius, otl, 1.0],
                };
                {
                    let mut pass = self.gpu.begin_pass(Some(bloom_a_rt), dont_care_color);
                    pass.set_viewport(0, 0, bw, bh);
                    pass.set_pipeline(dp.bloom_blur);
                    pass.set_uniform(0, &u_v);
                    pass.set_bindings(&Bindings {
                        textures: &[bloom_b_tex],
                        ..Default::default()
                    });
                    pass.draw(0, 3, 1);
                }
            }

            // Pass 3: Final composite (`scene_rt + bloom_a_rt` -> `dest`) + native-res 2D HUD.
            {
                let night_boost = if !self.lighting.is_interior && env.night_factor > 0.45 {
                    1.75
                } else {
                    0.92
                };
                let post_u = PostFxUniforms {
                    flags: [
                        otl,
                        (pfx.bloom_strength * night_boost).clamp(0.0, 1.5),
                        pfx.blur_strength.clamp(0.0, 1.0),
                        pfx.vignette_strength.clamp(0.0, 1.0),
                    ],
                    imgs_grade: [
                        pfx.imgs_saturation,
                        pfx.imgs_brightness,
                        pfx.imgs_contrast,
                        pfx.imgs_tint_amount,
                    ],
                    imgs_tint: [
                        pfx.imgs_tint_color[0],
                        pfx.imgs_tint_color[1],
                        pfx.imgs_tint_color[2],
                        pfx.splatter_alpha,
                    ],
                    imad_fade: pfx.imad_fade_rgba,
                    imad_tint: pfx.imad_tint_rgba,
                    texel: [1.0 / (world_w as f32), 1.0 / (world_h as f32), 0.0, 0.0],
                };
                let mut pass = self.gpu.begin_pass(dest, dont_care_color);
                pass.set_viewport(0, 0, out_w, out_h);
                pass.set_pipeline(dp.postfx);
                pass.set_uniform(0, &post_u);
                pass.set_bindings(&Bindings {
                    textures: &[scene_tex, bloom_a_tex, ssao_a_tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
                if hud_verts > 0 {
                    self.hud.draw_prepared(&mut pass, hud_verts, out_w, out_h);
                    stats.draw_calls += 1;
                }
            }
        } else if scaled_blit {
            // Handheld scaled pass (only when render_scale < 0.995): bilinear upscale + native-res HUD.
            let blit_pipe = self.pipelines.blit;
            let blit_u = BlitUniforms {
                flags: [if origin_top_left { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
            };
            let mut pass = self.gpu.begin_pass(
                dest,
                PassAction {
                    color_load: LoadOp::DontCare,
                    color_store: StoreOp::Store,
                    depth_load: LoadOp::DontCare,
                    depth_store: StoreOp::DontCare,
                },
            );
            pass.set_viewport(0, 0, out_w, out_h);
            if let Some(tex) = scale_tex {
                pass.set_pipeline(blit_pipe);
                pass.set_uniform(0, &blit_u);
                pass.set_bindings(&Bindings {
                    textures: &[tex],
                    ..Default::default()
                });
                pass.draw(0, 3, 1);
            }
            if hud_verts > 0 {
                self.hud.draw_prepared(&mut pass, hud_verts, out_w, out_h);
                stats.draw_calls += 1;
            }
        }

        stats
    }

    fn select_interior_shadow_light(&self, cam_pos: Vec3) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (idx, l) in self.point_lights.iter().enumerate() {
            if l.radius < 90.0 || l.intensity < 0.08 {
                continue;
            }
            let d = l.pos.sub(cam_pos).length();
            if d > (l.radius * 1.45).max(320.0) || d > 1100.0 {
                continue;
            }
            let in_range = if d < l.radius * 1.15 { 1.35 } else { 0.75 };
            let dist_w = (1.0 - (d / (l.radius.max(120.0) * 1.35)).clamp(0.0, 0.92)).max(0.08);
            let power = l.intensity.clamp(0.1, 4.0) * l.radius.clamp(120.0, 900.0);
            let height_bonus = if l.pos.z >= cam_pos.z - 22.0 { 1.28 } else { 0.48 };
            let mut score = power * dist_w * in_range * height_bonus;
            if self.prev_interior_shadow_light == Some(idx) {
                score *= 1.15;
            }
            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, idx));
            }
        }
        best.map(|(_, idx)| idx)
    }

    fn select_active_lights(
        &self,
        cam_pos: Vec3,
        time_sec: f32,
        pin_first: Option<usize>,
        out_rel_rad: &mut [[f32; 4]; MAX_POINT_LIGHTS],
        out_col_int: &mut [[f32; 4]; MAX_POINT_LIGHTS],
        out_falloff: &mut [[f32; 4]; 2],
    ) -> usize {
        if self.point_lights.is_empty() {
            return 0;
        }
        let mut ranked: Vec<(f32, usize, &PointLight)> = self
            .point_lights
            .iter()
            .enumerate()
            .filter(|(idx, _)| pin_first != Some(*idx))
            .map(|(idx, l)| {
                let d = l.pos.sub(cam_pos).length();
                // Rank by normalized distance so bright close lights win cleanly.
                let score = d / l.radius.max(64.0) + d * 0.0005;
                (score, idx, l)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut chosen: Vec<&PointLight> = Vec::with_capacity(MAX_POINT_LIGHTS);
        if let Some(pidx) = pin_first {
            if let Some(pl) = self.point_lights.get(pidx) {
                chosen.push(pl);
            }
        }
        for (_, _, l) in ranked {
            if chosen.len() >= MAX_POINT_LIGHTS {
                break;
            }
            chosen.push(l);
        }

        let count = chosen.len();
        for (i, l) in chosen.into_iter().enumerate() {
            let rel = l.pos.sub(cam_pos);
            let eff_flags = if l.flags != 0 {
                l.flags
            } else if l.flicker {
                LIGH_FLAG_FLICKER
            } else {
                0
            };
            let phase = l.pos.x * 0.0173 + l.pos.y * 0.0311 + l.pos.z * 0.0479 + l.phase * 0.1;
            let (inten_mult, rad_mult, col_mult) =
                eval_light_modulation(eff_flags, time_sec, phase);
            let intensity = l.intensity * inten_mult;
            let radius = l.radius * rad_mult;
            out_rel_rad[i] = [rel.x, rel.y, rel.z, radius];
            out_col_int[i] = [
                l.color[0] * col_mult[0],
                l.color[1] * col_mult[1],
                l.color[2] * col_mult[2],
                intensity,
            ];
            out_falloff[i / 4][i % 4] = if l.falloff.is_finite() && l.falloff > 0.05 {
                l.falloff.clamp(0.25, 4.0)
            } else {
                1.0
            };
        }
        count
    }

    /// Render the scene (including viewmodel & HUD if provided) into an offscreen target of exact
    /// `(width, height)` and write a binary P6 PPM file.
    pub fn render_to_ppm<P: AsRef<Path>>(
        &mut self,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
        out_path: P,
    ) -> Result<FrameStats, String> {
        let w = width.max(1);
        let h = height.max(1);
        let rt = self.gpu.create_render_target(&RenderTargetDesc {
            width: w as u32,
            height: h as u32,
            with_depth: true,
            sampler: SamplerDesc::linear_clamp(),
            label: "scene_ppm_rt",
        })?;
        let stats = self.render_into_target(Some(rt), camera, w, h, params);
        let res = self.gpu.save_target_ppm(rt, w as u32, h as u32, out_path);
        self.gpu.destroy_render_target(rt);
        self.gpu.commit();
        res?;
        Ok(stats)
    }
}

#[inline]
fn vec3_pad(v: Vec3) -> [f32; 4] {
    [v.x, v.y, v.z, 0.0]
}

#[inline]
fn rgb_pad(c: [f32; 3]) -> [f32; 4] {
    [c[0], c[1], c[2], 0.0]
}

fn record_backdrop(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    tex: TextureId,
    uniforms: &BackdropUniforms,
) {
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, uniforms);
    pass.set_bindings(&Bindings {
        textures: &[tex],
        ..Default::default()
    });
    pass.draw(0, 3, 1);
}

#[inline]
fn build_draw_uniforms(b: &GpuBatch, model: [f32; 16], alpha_ref: f32, efsh: EfshDrawOverlay) -> WorldDrawUniforms {
    let flag_bits = (if b.is_skin { 1.0 } else { 0.0 }) + (if b.has_env_mask { 2.0 } else { 0.0 });
    WorldDrawUniforms {
        model,
        params: [
            alpha_ref,
            if b.unlit { 1.0 } else { 0.0 },
            if efsh.edge_falloff > 0.05 { efsh.edge_falloff } else { 1.5 },
            flag_bits,
        ],
        emissive_spec: [
            b.emissive_color[0],
            b.emissive_color[1],
            b.emissive_color[2],
            b.spec_strength,
        ],
        mat_params: [
            b.glossiness,
            if b.has_normal_map { 1.0 } else { 0.0 },
            if b.has_glow_map { 1.0 } else { 0.0 },
            b.env_scale,
        ],
        efsh_fill: efsh.fill_rgba,
        efsh_edge: efsh.edge_rgba,
    }
}

#[allow(clippy::too_many_arguments)]
fn record_batch(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    b: &GpuBatch,
    model: [f32; 16],
    alpha_ref: f32,
    shadow_tex: TextureId,
    is_desktop: bool,
    efsh: EfshDrawOverlay,
    stats: &mut FrameStats,
) {
    if b.index_count == 0 {
        return;
    }
    let draw_u = build_draw_uniforms(b, model, alpha_ref, efsh);
    let tex_slots: &[TextureId] = if is_desktop {
        &[b.texture, b.normal_texture, b.glow_texture, shadow_tex]
    } else {
        &[b.texture]
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(1, &draw_u);
    pass.set_bindings(&Bindings {
        vertex_buffers: &[b.vbo],
        index_buffer: Some((b.ebo, IndexType::U32, 0)),
        textures: tex_slots,
        ..Default::default()
    });
    pass.draw_indexed(0, b.index_count, 1);
    stats.draw_calls += 1;
    stats.triangles += (b.index_count as usize) / 3;
}

#[allow(clippy::too_many_arguments)]
fn record_actor_batch(
    pass: &mut Pass<'_>,
    pipelines: Pipelines,
    actor: &GpuActorGroup,
    batch_idx: usize,
    b: &GpuBatch,
    model: [f32; 16],
    alpha_ref: f32,
    shadow_tex: TextureId,
    is_desktop: bool,
    efsh: EfshDrawOverlay,
    stats: &mut FrameStats,
) {
    if b.index_count == 0 {
        return;
    }
    let ds = b.double_sided as usize;
    let use_gpu_skin = !actor.use_cpu_skin
        && b.skin_src_vbo.is_valid()
        && b.skin_weights_vbo.is_valid()
        && actor.bone_palettes.get(batch_idx).and_then(|o| o.as_ref()).is_some();

    if use_gpu_skin {
        if let Some(bones) = actor.bone_palettes.get(batch_idx).and_then(|o| o.as_ref()) {
            let pipe = match b.alpha_mode {
                AlphaMode::Opaque | AlphaMode::TerrainSplat => pipelines.skinned_opaque[ds],
                AlphaMode::AlphaTest(_) => pipelines.skinned_alpha_test[ds],
                AlphaMode::AlphaBlend => pipelines.skinned_alpha_blend[ds],
                AlphaMode::Additive => pipelines.skinned_additive[ds],
            };
            let draw_u = build_draw_uniforms(b, model, alpha_ref, efsh);
            let tex_slots: &[TextureId] = if is_desktop {
                &[b.texture, b.normal_texture, b.glow_texture, shadow_tex]
            } else {
                &[b.texture]
            };
            pass.set_pipeline(pipe);
            pass.set_uniform(1, &draw_u);
            pass.set_uniform(2, bones);
            pass.set_bindings(&Bindings {
                vertex_buffers: &[b.skin_src_vbo, b.skin_weights_vbo],
                index_buffer: Some((b.ebo, IndexType::U32, 0)),
                textures: tex_slots,
                ..Default::default()
            });
            pass.draw_indexed(0, b.index_count, 1);
            stats.draw_calls += 1;
            stats.triangles += (b.index_count as usize) / 3;
            return;
        }
    }

    let pipe = match b.alpha_mode {
        AlphaMode::Opaque | AlphaMode::TerrainSplat => pipelines.opaque[ds],
        AlphaMode::AlphaTest(_) => pipelines.alpha_test[ds],
        AlphaMode::AlphaBlend => pipelines.alpha_blend[ds],
        AlphaMode::Additive => pipelines.additive[ds],
    };
    record_batch(pass, pipe, b, model, alpha_ref, shadow_tex, is_desktop, efsh, stats);
}

fn record_shadow_batch(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    b: &GpuBatch,
    light_vp: &Mat4,
    model: [f32; 16],
    alpha_ref: f32,
    bind_tex: bool,
) {
    if b.index_count == 0 {
        return;
    }
    let su = ShadowUniforms {
        light_view_proj: light_vp.c,
        model,
        params: [alpha_ref, 0.0, 0.0, 0.0],
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, &su);
    if bind_tex {
        pass.set_bindings(&Bindings {
            vertex_buffers: &[b.vbo],
            index_buffer: Some((b.ebo, IndexType::U32, 0)),
            textures: &[b.texture],
            ..Default::default()
        });
    } else {
        pass.set_bindings(&Bindings {
            vertex_buffers: &[b.vbo],
            index_buffer: Some((b.ebo, IndexType::U32, 0)),
            ..Default::default()
        });
    }
    pass.draw_indexed(0, b.index_count, 1);
}

fn record_actor_shadow(
    pass: &mut Pass<'_>,
    dp: DesktopPipelines,
    actor: &GpuActorGroup,
    light_vp: &Mat4,
    model: [f32; 16],
) {
    for (bi, b) in actor.batches.iter().enumerate() {
        if b.index_count == 0 || !matches!(b.alpha_mode, AlphaMode::Opaque | AlphaMode::AlphaTest(_)) {
            continue;
        }
        let use_gpu_skin = !actor.use_cpu_skin
            && b.skin_src_vbo.is_valid()
            && b.skin_weights_vbo.is_valid()
            && actor.bone_palettes.get(bi).and_then(|o| o.as_ref()).is_some();
        if use_gpu_skin && matches!(b.alpha_mode, AlphaMode::Opaque) {
            if let Some(bones) = actor.bone_palettes.get(bi).and_then(|o| o.as_ref()) {
                let su = ShadowUniforms {
                    light_view_proj: light_vp.c,
                    model,
                    params: [0.0; 4],
                };
                pass.set_pipeline(dp.shadow_skinned);
                pass.set_uniform(0, &su);
                pass.set_uniform(2, bones);
                pass.set_bindings(&Bindings {
                    vertex_buffers: &[b.skin_src_vbo, b.skin_weights_vbo],
                    index_buffer: Some((b.ebo, IndexType::U32, 0)),
                    ..Default::default()
                });
                pass.draw_indexed(0, b.index_count, 1);
                continue;
            }
        }
        match b.alpha_mode {
            AlphaMode::Opaque => {
                record_shadow_batch(pass, dp.shadow_opaque, b, light_vp, model, 0.0, false);
            }
            AlphaMode::AlphaTest(t) => {
                record_shadow_batch(pass, dp.shadow_alpha, b, light_vp, model, t as f32 / 255.0, true);
            }
            _ => {}
        }
    }
}

fn record_depth_batch(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    b: &GpuBatch,
    model: [f32; 16],
    sentinel_override: f32,
) {
    if b.index_count == 0 {
        return;
    }
    let du = DepthDrawUniforms {
        model,
        params: [sentinel_override, 0.0, 0.0, 0.0],
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(1, &du);
    pass.set_bindings(&Bindings {
        vertex_buffers: &[b.vbo],
        index_buffer: Some((b.ebo, IndexType::U32, 0)),
        ..Default::default()
    });
    pass.draw_indexed(0, b.index_count, 1);
}

fn record_actor_depth(
    pass: &mut Pass<'_>,
    dp: DesktopPipelines,
    actor: &GpuActorGroup,
    model: [f32; 16],
) {
    for (bi, b) in actor.batches.iter().enumerate() {
        if b.index_count == 0 || !matches!(b.alpha_mode, AlphaMode::Opaque) {
            continue;
        }
        let ds = b.double_sided as usize;
        let use_gpu_skin = !actor.use_cpu_skin
            && b.skin_src_vbo.is_valid()
            && b.skin_weights_vbo.is_valid()
            && actor.bone_palettes.get(bi).and_then(|o| o.as_ref()).is_some();
        if use_gpu_skin {
            if let Some(bones) = actor.bone_palettes.get(bi).and_then(|o| o.as_ref()) {
                let du = DepthDrawUniforms {
                    model,
                    params: [0.0; 4],
                };
                pass.set_pipeline(dp.depth_prepass_skinned[ds]);
                pass.set_uniform(1, &du);
                pass.set_uniform(2, bones);
                pass.set_bindings(&Bindings {
                    vertex_buffers: &[b.skin_src_vbo, b.skin_weights_vbo],
                    index_buffer: Some((b.ebo, IndexType::U32, 0)),
                    ..Default::default()
                });
                pass.draw_indexed(0, b.index_count, 1);
                continue;
            }
        }
        record_depth_batch(pass, dp.depth_prepass_static[ds], b, model, 0.0);
    }
}

#[allow(clippy::too_many_arguments)]
/// Compute the shared `(hands_world_xf, weapon_world_xf)` transforms for 1st-person rendering,
/// SSAO depth sentinel prepass, and exact `ProjectileNode` / `ShellCasingNode` world placement.
fn compute_viewmodel_transforms(
    vm_opt: Option<&GpuViewmodel>,
    camera: &Camera,
    anim: ViewmodelAnim,
) -> (Option<Transform>, Option<Transform>) {
    let fwd = camera.forward();
    let right = camera.right();
    let up = camera.up();
    // Camera basis matrix: columns are (right, fwd, up) so Camera1st (+X=right, +Y=forward, +Z=up)
    // maps directly into world space anchored at `camera.pos`.
    let cam_basis = Mat3::from_rows([
        right.x, fwd.x, up.x, //
        right.y, fwd.y, up.y, //
        right.z, fwd.z, up.z,
    ]);

    let aim_raw = anim.aim_blend.clamp(0.0, 1.0);
    let aim_s = aim_raw * aim_raw * (3.0 - 2.0 * aim_raw);
    let hip_att = 1.0 - aim_s * 0.80;
    let recoil = anim.recoil.clamp(0.0, 1.5);
    let equip = anim.equip_dip.clamp(0.0, 1.0);
    let sprint = anim.sprint_blend.clamp(0.0, 1.0) * (1.0 - aim_s);
    let land = anim.land_dip.clamp(-0.4, 1.5);
    let sway_x = anim.sway[0].clamp(-1.8, 1.8) * hip_att;
    let sway_z = anim.sway[1].clamp(-1.8, 1.8) * hip_att;
    let strafe_roll_deg = anim.strafe_roll.clamp(-3.2, 3.2) * hip_att;
    let idle_x = (anim.idle_phase * 1.15).sin() * 0.14 * hip_att;
    let idle_z = (anim.idle_phase * 2.30).sin() * 0.11 * hip_att;

    if let Some(cam_inv) = anim.rig_cam_inv {
        let bob_x = anim.bob_phase.cos() * 0.34 * anim.bob_amount * hip_att;
        let bob_z = (anim.bob_phase * 2.0).sin().abs() * 0.30 * anim.bob_amount * hip_att;
        let mut nudge_trans = Vec3::new(
            bob_x + idle_x - sway_x * 0.55 - sprint * 1.1,
            -recoil * 1.75 - sprint * 0.6,
            -bob_z + idle_z - sway_z * 0.42 - equip * 10.5 - sprint * 2.4 - land * 1.8 + recoil * 0.28,
        );
        let pitch_deg = (recoil * 2.8 + anim.recoil_pitch) * (1.0 - aim_s * 0.35)
            - equip * 16.0
            - sprint * 10.0
            - land * 2.6
            - sway_z * 1.1;
        let yaw_deg = anim.recoil_yaw * (1.0 - aim_s * 0.35) + sprint * 14.0 - sway_x * 1.4;
        let roll_deg = strafe_roll_deg + sprint * 8.0;
        let nudge_rot = Mat3::from_axis_angle(Vec3::Z, yaw_deg.to_radians())
            .mul_mat3(&Mat3::from_axis_angle(Vec3::X, pitch_deg.to_radians()))
            .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, roll_deg.to_radians()));

        // Smoothstep ADS iron-sight alignment: shift `##SightingNode` toward camera eye `(0, 0, 0)`.
        if aim_s > 1e-4 {
            if let (Some(vm), Some(wpn_skel)) = (vm_opt, anim.rig_weapon_world) {
                if let Some(sight_local) = vm.sighting_node {
                    let wpn_in_cam = cam_inv.combine(&wpn_skel);
                    let sight_in_cam = wpn_in_cam.transform_point(sight_local);
                    nudge_trans = nudge_trans.add(Vec3::new(
                        (-sight_in_cam.x).clamp(-24.0, 24.0) * aim_s,
                        (-sight_in_cam.y).clamp(-24.0, 24.0) * aim_s,
                        (-sight_in_cam.z).clamp(-24.0, 24.0) * aim_s,
                    ));
                }
            }
        }

        let cam_world = Transform {
            translation: camera.pos,
            rotation: cam_basis,
            scale: 1.0,
        };
        let cam_nudge = Transform {
            translation: nudge_trans,
            rotation: nudge_rot,
            scale: 1.0,
        };
        let rig_to_world = cam_world.combine(&cam_nudge).combine(&cam_inv);
        let wpn_world = anim.rig_weapon_world.map(|w| rig_to_world.combine(&w));
        return (Some(rig_to_world), wpn_world);
    }

    let Some(vm) = vm_opt else {
        return (None, None);
    };
    let bob_x = anim.bob_phase.cos() * 0.42 * anim.bob_amount * hip_att;
    let bob_z = (anim.bob_phase * 2.0).sin().abs() * 0.42 * anim.bob_amount * hip_att;
    let reload = anim.reload_dip.clamp(0.0, 1.0);
    let swing = anim.melee_swing.clamp(0.0, 1.0);
    let swing_arc = (swing * std::f32::consts::PI).sin();
    let rx_off = anim.rig_offset[0].clamp(-6.0, 6.0);
    let ry_off = anim.rig_offset[1].clamp(-6.0, 6.0);
    let rz_off = anim.rig_offset[2].clamp(-6.0, 6.0);

    let off_right = 5.8 * (1.0 - aim_s * 0.88) + bob_x + idle_x - sway_x * 0.65 - swing_arc * 6.5
        - sprint * 1.4
        + rx_off;
    let off_fwd =
        17.5 - aim_s * 2.5 - recoil * 2.8 - equip * 4.5 - sprint * 0.8 + swing_arc * 2.4 + ry_off;
    let off_up = -4.0 * (1.0 - aim_s * 0.48) - bob_z + idle_z - sway_z * 0.50 - reload * 7.5
        - equip * 12.5
        - sprint * 2.4
        - land * 1.8
        + recoil * 0.6
        - swing_arc * 2.2
        + rz_off;

    let anchor = camera
        .pos
        .add(right.scale(off_right))
        .add(fwd.scale(off_fwd))
        .add(up.scale(off_up));

    let yaw_in = (7.5_f32 * (1.0 - aim_s)
        + swing_arc * 42.0
        + sprint * 14.0
        + anim.recoil_yaw * (1.0 - aim_s * 0.35)
        - sway_x * 1.4)
        .to_radians();
    let pitch_kick = (1.5 * (1.0 - aim_s)
        + (recoil * 9.0 + anim.recoil_pitch) * (1.0 - aim_s * 0.35)
        - reload * 28.0
        - equip * 36.0
        - sprint * 10.0
        - land * 2.6
        - swing_arc * 24.0
        - sway_z * 1.1)
        .to_radians();
    let roll_tilt =
        (reload * 18.0 + equip * 22.0 + swing_arc * 32.0 + strafe_roll_deg + sprint * 8.0)
            .to_radians();
    let local_anim_rot = Mat3::from_axis_angle(Vec3::Z, yaw_in)
        .mul_mat3(&Mat3::from_axis_angle(Vec3::X, pitch_kick))
        .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, roll_tilt));

    let rot = cam_basis.mul_mat3(&local_anim_rot).mul_mat3(&vm.align_rot);
    let center_offset = rot.mul_vec3(vm.local_center).scale(vm.norm_scale);
    let wpn_xf = Transform {
        translation: anchor.sub(center_offset),
        rotation: rot,
        scale: vm.norm_scale,
    };
    (None, Some(wpn_xf))
}

fn record_viewmodel_depth_sentinel(
    pass: &mut Pass<'_>,
    dp: DesktopPipelines,
    vm_opt: Option<&GpuViewmodel>,
    hands_opt: Option<&[GpuBatch]>,
    camera: &Camera,
    aspect: f32,
    view: &Mat4,
    anim: ViewmodelAnim,
) {
    pass.clear_depth(1.0);
    let vm_proj = Mat4::perspective(55.0_f32.to_radians(), aspect, 0.5, 250.0);
    let vm_vp = vm_proj.mul(view);
    let dp_frame = DepthFrameUniforms {
        view_proj: vm_vp.c,
        view: view.c,
        params: [SSAO_MAX_DEPTH, 0.0, 0.0, 0.0],
    };
    pass.set_uniform(0, &dp_frame);

    let (hands_xf, wpn_xf) = compute_viewmodel_transforms(vm_opt, camera, anim);
    if let (Some(hands), Some(hxf)) = (hands_opt, hands_xf) {
        let hm = Mat4::from_transform(&hxf);
        for b in hands {
            if matches!(b.alpha_mode, AlphaMode::Opaque) {
                record_depth_batch(
                    pass,
                    dp.depth_prepass_static[b.double_sided as usize],
                    b,
                    hm.c,
                    1.0,
                );
            }
        }
    }
    if let (Some(vm), Some(wxf)) = (vm_opt, wpn_xf) {
        let wm = Mat4::from_transform(&wxf);
        for b in &vm.batches {
            if matches!(b.alpha_mode, AlphaMode::Opaque) {
                record_depth_batch(
                    pass,
                    dp.depth_prepass_static[b.double_sided as usize],
                    b,
                    wm.c,
                    1.0,
                );
            }
        }
    }
}

fn record_sky(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    camera: &Camera,
    aspect: f32,
    env: &MojaveEnvironment,
    time_sec: f32,
    is_desktop: bool,
) {
    let tan_half = (0.5 * camera.fov_y_deg.to_radians()).tan();
    let cf = camera.forward();
    let u = SkyUniforms {
        cam_forward: [cf.x, cf.y, cf.z, if is_desktop { 1.0 } else { 0.0 }],
        cam_right: vec3_pad(camera.right()),
        cam_up: vec3_pad(camera.up()),
        proj_night: [tan_half * aspect, tan_half, env.night_factor, time_sec],
        sun_dir: vec3_pad(env.sun_dir),
        sun_color: rgb_pad(env.sun_color),
        moon_dir: vec3_pad(env.moon_dir),
        sky_top: rgb_pad(env.sky_top),
        sky_mid: rgb_pad(env.sky_mid),
        sky_horizon: rgb_pad(env.sky_horizon),
        clouds_lower: [
            env.clouds_lower[0],
            env.clouds_lower[1],
            env.clouds_lower[2],
            env.cloud_speed,
        ],
        clouds_upper: [
            env.clouds_upper[0],
            env.clouds_upper[1],
            env.clouds_upper[2],
            env.cloud_coverage,
        ],
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, &u);
    pass.set_bindings(&Bindings::default());
    pass.draw(0, 3, 1);
}

#[allow(clippy::too_many_arguments)]
fn record_mojave_skyline(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    vbo: BufferId,
    ebo: BufferId,
    index_count: u32,
    white_tex: TextureId,
    flat_normal_tex: TextureId,
    black_tex: TextureId,
    white_shadow_tex: TextureId,
    is_desktop: bool,
    camera: &Camera,
    aspect: f32,
    stats: &mut FrameStats,
) {
    let sky_view = Mat4::look_at(Vec3::ZERO, camera.forward(), Vec3::Z);
    let sky_proj = Mat4::perspective(camera.fov_y_deg.to_radians(), aspect, 50.0, 25000.0);
    let sky_vp = sky_proj.mul(&sky_view);
    let frame_u = WorldFrameUniforms {
        view_proj: sky_vp.c,
        light_view_proj: Mat4::IDENTITY.c,
        cam_pos: [0.0; 4],
        sun_dir: [0.0, 0.0, 1.0, 0.0],
        sun_color: [0.0; 4],
        ambient_color: [0.0; 4],
        sky_color: [0.0; 4],
        ground_color: [0.0; 4],
        fog_color: [0.0; 4],
        fog_params: [1.0e9, 2.0e9, 0.0, 0.0],
        shadow_params: [0.0; 4],
        light_rel_rad: [[0.0; 4]; MAX_POINT_LIGHTS],
        light_col_int: [[0.0; 4]; MAX_POINT_LIGHTS],
        light_falloff: [[1.0; 4]; 2],
    };
    let draw_u = WorldDrawUniforms::simple(Mat4::IDENTITY.c, 0.0, true);
    let tex_slots: &[TextureId] = if is_desktop {
        &[white_tex, flat_normal_tex, black_tex, white_shadow_tex]
    } else {
        &[white_tex]
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, &frame_u);
    pass.set_uniform(1, &draw_u);
    pass.set_bindings(&Bindings {
        vertex_buffers: &[vbo],
        index_buffer: Some((ebo, IndexType::U32, 0)),
        textures: tex_slots,
        ..Default::default()
    });
    pass.draw_indexed(0, index_count, 1);
    stats.draw_calls += 1;
    stats.triangles += (index_count as usize) / 3;
}

/// 2-pass distant World LOD rendering using the opaque world pipeline.
/// Uses `[near=2000, far=450000]` for full 24-bit depth precision across the Mojave, then clears
/// depth so the active `3×3` near world draws cleanly on top with zero z-fighting.
#[allow(clippy::too_many_arguments)]
fn record_world_lod(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    camera: &Camera,
    aspect: f32,
    env: &MojaveEnvironment,
    fog_color: [f32; 3],
    lod_tiles: &HashMap<LodTileKey, GpuLodTile>,
    lod_order: &[LodTileKey],
    lod_textures: &HashMap<String, GpuLodTexture>,
    missing_tex: TextureId,
    flat_normal_tex: TextureId,
    black_tex: TextureId,
    white_shadow_tex: TextureId,
    is_desktop: bool,
    stats: &mut FrameStats,
) {
    let lod_view = camera.view_matrix();
    let lod_proj = Mat4::perspective(camera.fov_y_deg.to_radians(), aspect, 2_000.0, 450_000.0);
    let lod_vp = lod_proj.mul(&lod_view);
    let lod_frustum = Frustum::from_view_proj(&lod_vp);
    let lod_fog = [
        fog_color[0] * 0.65 + env.sky_horizon[0] * 0.35,
        fog_color[1] * 0.65 + env.sky_horizon[1] * 0.35,
        fog_color[2] * 0.65 + env.sky_horizon[2] * 0.35,
    ];
    let frame_u = WorldFrameUniforms {
        view_proj: lod_vp.c,
        light_view_proj: Mat4::IDENTITY.c,
        cam_pos: vec3_pad(camera.pos),
        sun_dir: vec3_pad(env.light_dir),
        sun_color: rgb_pad(env.sun_color),
        ambient_color: rgb_pad(env.ambient_color),
        sky_color: rgb_pad(env.sky_mid),
        ground_color: rgb_pad(env.ground_color),
        fog_color: rgb_pad(lod_fog),
        fog_params: [14_000.0, 260_000.0, 0.0, 0.0],
        shadow_params: [0.0; 4],
        light_rel_rad: [[0.0; 4]; MAX_POINT_LIGHTS],
        light_col_int: [[0.0; 4]; MAX_POINT_LIGHTS],
        light_falloff: [[1.0; 4]; 2],
    };

    pass.clear_depth(1.0);
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, &frame_u);

    let mut drawn = 0usize;
    for key in lod_order {
        if drawn >= LOD_MAX_ACTIVE_TILES {
            break;
        }
        let Some(tile) = lod_tiles.get(key) else {
            continue;
        };
        if tile.index_count == 0 || !lod_frustum.intersects_aabb(&tile.aabb) {
            continue;
        }
        let tex_id = tile
            .tex_key
            .as_ref()
            .and_then(|k| lod_textures.get(k))
            .map(|t| t.id)
            .unwrap_or(missing_tex);
        let _ = tile.is_terrain;
        let draw_u = WorldDrawUniforms::simple(tile.model.c, 0.0, false);
        let tex_slots: &[TextureId] = if is_desktop {
            &[tex_id, flat_normal_tex, black_tex, white_shadow_tex]
        } else {
            &[tex_id]
        };
        pass.set_uniform(1, &draw_u);
        pass.set_bindings(&Bindings {
            vertex_buffers: &[tile.vbo],
            index_buffer: Some((tile.ebo, IndexType::U32, 0)),
            textures: tex_slots,
            ..Default::default()
        });
        pass.draw_indexed(0, tile.index_count, 1);
        drawn += 1;
        stats.draw_calls += 1;
        stats.triangles += tile.triangle_count;
    }

    // Clear depth buffer before rendering the near [6..28000] active 3×3 world pass.
    pass.clear_depth(1.0);
}

#[allow(clippy::too_many_arguments)]
fn record_water(
    pass: &mut Pass<'_>,
    pipeline: PipelineId,
    water: &GpuWater,
    noise_tex: TextureId,
    depth_tex: TextureId,
    has_depth: bool,
    origin_top_left: bool,
    style: &WaterStyle,
    vp: &Mat4,
    cam_pos: Vec3,
    time_sec: f32,
    sun_dir: Vec3,
    sun_color: [f32; 3],
    sky_color: [f32; 3],
    fog_color: [f32; 3],
    fog_range: (f32, f32),
    stats: &mut FrameStats,
) {
    let u = WaterUniforms {
        view_proj: vp.c,
        cam_pos_time: [cam_pos.x, cam_pos.y, cam_pos.z, time_sec],
        sun_dir: vec3_pad(sun_dir),
        sun_color: rgb_pad(sun_color),
        sky_color: rgb_pad(sky_color),
        fog_color: rgb_pad(fog_color),
        fog_range: [fog_range.0, fog_range.1, style.fog_near, style.fog_far],
        shallow_color: [
            style.shallow_color[0],
            style.shallow_color[1],
            style.shallow_color[2],
            style.opacity,
        ],
        deep_color: [
            style.deep_color[0],
            style.deep_color[1],
            style.deep_color[2],
            if style.reflective { 1.0 } else { 0.0 },
        ],
        reflection_color: [
            style.reflection_color[0],
            style.reflection_color[1],
            style.reflection_color[2],
            1.0,
        ],
        depth_params: [
            if has_depth { 1.0 } else { 0.0 },
            if origin_top_left { 1.0 } else { 0.0 },
            SSAO_MAX_DEPTH,
            0.0,
        ],
    };
    pass.set_pipeline(pipeline);
    pass.set_uniform(0, &u);
    pass.set_bindings(&Bindings {
        vertex_buffers: &[water.vbo],
        textures: &[noise_tex, depth_tex],
        ..Default::default()
    });
    pass.draw(0, water.vertex_count, 1);
    stats.draw_calls += 1;
    stats.triangles += (water.vertex_count as usize) / 3;
}

#[allow(clippy::too_many_arguments)]
fn record_viewmodel(
    pass: &mut Pass<'_>,
    pipelines: Pipelines,
    vm_opt: Option<&GpuViewmodel>,
    hands_opt: Option<&[GpuBatch]>,
    camera: &Camera,
    aspect: f32,
    anim: ViewmodelAnim,
    base_frame: &WorldFrameUniforms,
    white_shadow_tex: TextureId,
    is_desktop: bool,
    stats: &mut FrameStats,
) {
    pass.clear_depth(1.0);

    // Tight near-plane viewmodel projection (55° vertical FOV) so arms & weapon never clip walls.
    let vm_proj = Mat4::perspective(55.0_f32.to_radians(), aspect, 0.5, 250.0);
    let vm_vp = vm_proj.mul(&camera.view_matrix());

    let mut vm_frame = *base_frame;
    vm_frame.view_proj = vm_vp.c;
    // Viewmodel uses unshadowed direct lighting so near-camera shadow frustum acne never affects arms/weapon.
    vm_frame.shadow_params = [0.0; 4];
    pass.set_uniform(0, &vm_frame);
    let no_efsh = EfshDrawOverlay::default();

    let (hands_xf, wpn_xf) = compute_viewmodel_transforms(vm_opt, camera, anim);
    let hands_model = hands_xf.map(|xf| Mat4::from_transform(&xf));
    let wpn_model = wpn_xf.map(|xf| Mat4::from_transform(&xf));

    // 3-tier sub-pass order (Opaque -> AlphaTest -> AlphaBlend/Additive) preserves Early-Z
    // on `WORLD_HANDHELD_OPAQUE` and composites Pip-Boy screen glare/glows cleanly on top.
    let draw_tier = |pass: &mut Pass<'_>, stats: &mut FrameStats, tier: u8| {
        let draw_slice = |pass: &mut Pass<'_>,
                          stats: &mut FrameStats,
                          slice: &[GpuBatch],
                          model_c: [f32; 16]| {
            for b in slice {
                match (tier, b.alpha_mode) {
                    (0, AlphaMode::Opaque | AlphaMode::TerrainSplat) => {
                        record_batch(
                            pass,
                            pipelines.opaque[b.double_sided as usize],
                            b,
                            model_c,
                            0.0,
                            white_shadow_tex,
                            is_desktop,
                            no_efsh,
                            stats,
                        );
                    }
                    (1, AlphaMode::AlphaTest(thresh)) => {
                        record_batch(
                            pass,
                            pipelines.alpha_test[b.double_sided as usize],
                            b,
                            model_c,
                            thresh as f32 / 255.0,
                            white_shadow_tex,
                            is_desktop,
                            no_efsh,
                            stats,
                        );
                    }
                    (2, AlphaMode::AlphaBlend) => {
                        record_batch(
                            pass,
                            pipelines.alpha_blend[b.double_sided as usize],
                            b,
                            model_c,
                            0.01,
                            white_shadow_tex,
                            is_desktop,
                            no_efsh,
                            stats,
                        );
                    }
                    (2, AlphaMode::Additive) => {
                        record_batch(
                            pass,
                            pipelines.additive[b.double_sided as usize],
                            b,
                            model_c,
                            0.01,
                            white_shadow_tex,
                            is_desktop,
                            no_efsh,
                            stats,
                        );
                    }
                    _ => {}
                }
            }
        };
        if let (Some(hands), Some(hm)) = (hands_opt, hands_model) {
            draw_slice(pass, stats, hands, hm.c);
        }
        if let (Some(vm), Some(wm)) = (vm_opt, wpn_model) {
            draw_slice(pass, stats, &vm.batches, wm.c);
        }
    };

    draw_tier(pass, stats, 0);
    draw_tier(pass, stats, 1);
    draw_tier(pass, stats, 2);
}

/// Build a 12-triangle faceted crimson organic meat chunk fallback mesh (used when `BPTD`/`DEBR`
/// NIFs are absent, e.g. Pack v13–v30 or minimal synthetic ESMs).
fn build_procedural_gib_batch() -> openbryo_world::MeshBatch {
    let raw_pts = [
        Vec3::new(0.0, 0.0, 5.4),   // 0 top
        Vec3::new(5.2, 0.8, 1.1),   // 1 +X
        Vec3::new(1.4, 5.6, -0.6),  // 2 +Y
        Vec3::new(-4.8, 2.2, 0.9),  // 3 -X/+Y
        Vec3::new(-3.6, -4.4, -0.5),// 4 -X/-Y
        Vec3::new(3.2, -4.6, 0.4),  // 5 +X/-Y
        Vec3::new(0.3, -0.4, -4.9), // 6 bottom
    ];
    let tris: &[[usize; 3]] = &[
        [0, 1, 2],
        [0, 2, 3],
        [0, 3, 4],
        [0, 4, 5],
        [0, 5, 1],
        [6, 2, 1],
        [6, 3, 2],
        [6, 4, 3],
        [6, 5, 4],
        [6, 1, 5],
        [1, 3, 5],
        [2, 4, 1],
    ];
    let colors = [
        [152u8, 22, 18, 255],
        [124, 16, 16, 255],
        [176, 32, 24, 255],
        [104, 14, 14, 255],
    ];
    let mut vertices = Vec::with_capacity(tris.len() * 3);
    let mut indices = Vec::with_capacity(tris.len() * 3);
    let mut aabb = Aabb::EMPTY;
    for (ti, &[a, b, c]) in tris.iter().enumerate() {
        let pa = raw_pts[a];
        let pb = raw_pts[b];
        let pc = raw_pts[c];
        let n = pb.sub(pa).cross(pc.sub(pa)).normalize_or_z();
        let col = colors[ti % colors.len()];
        let base = vertices.len() as u32;
        for (k, p) in [pa, pb, pc].into_iter().enumerate() {
            aabb.expand(p);
            vertices.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                uv: match k {
                    0 => [0.0, 0.0],
                    1 => [1.0, 0.0],
                    _ => [0.5, 1.0],
                },
                color: col,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    openbryo_world::MeshBatch {
        vertices,
        indices,
        texture_path: None,
        alpha_mode: AlphaMode::Opaque,
        double_sided: true,
        unlit: false,
        layer: 0,
        aabb,
        max_draw_dist: 0.0,
        material: MaterialProps {
            spec_strength: 0.72,
            glossiness: 40.0,
            ..Default::default()
        },
    }
}

/// Build a 12-triangle (6-sided cylinder) gleaming golden brass shell casing mesh.
fn build_procedural_casing_batch() -> openbryo_world::MeshBatch {
    let r = 0.38f32;
    let hl = 0.92f32;
    const SIDES: usize = 6;
    let mut vertices = Vec::with_capacity(SIDES * 4);
    let mut indices = Vec::with_capacity(SIDES * 6);
    let mut aabb = Aabb::EMPTY;
    let brass_bright = [244u8, 204, 96, 255];
    let brass_rim = [192u8, 148, 56, 255];
    for s in 0..SIDES {
        let a0 = (s as f32) * (std::f32::consts::TAU / SIDES as f32);
        let a1 = ((s + 1) as f32) * (std::f32::consts::TAU / SIDES as f32);
        let (x0, z0) = (a0.cos() * r, a0.sin() * r);
        let (x1, z1) = (a1.cos() * r, a1.sin() * r);
        let p00 = Vec3::new(x0, -hl, z0);
        let p10 = Vec3::new(x1, -hl, z1);
        let p11 = Vec3::new(x1, hl, z1);
        let p01 = Vec3::new(x0, hl, z0);
        let n = Vec3::new(x0 + x1, 0.0, z0 + z1).normalize_or_z();
        let base = vertices.len() as u32;
        for (p, col) in [
            (p00, brass_rim),
            (p10, brass_rim),
            (p11, brass_bright),
            (p01, brass_bright),
        ] {
            aabb.expand(p);
            vertices.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                uv: [0.5, 0.5],
                color: col,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    openbryo_world::MeshBatch {
        vertices,
        indices,
        texture_path: None,
        alpha_mode: AlphaMode::Opaque,
        double_sided: true,
        unlit: false,
        layer: 0,
        aabb,
        max_draw_dist: 0.0,
        material: MaterialProps {
            spec_strength: 0.95,
            glossiness: 68.0,
            env_scale: 0.85,
            ..Default::default()
        },
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.clear_world_lod();
        self.clear_scene();
        self.destroy_scale_target();
        self.destroy_desktop_targets();
        if let Some(vm) = self.viewmodel.take() {
            for b in &vm.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        if let Some(hands) = self.viewmodel_hands.take() {
            for b in &hands {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        if let Some(pa) = self.player_actor.take() {
            for b in &pa.batches {
                delete_gpu_batch(&mut self.gpu, b);
            }
        }
        for b in self.fallback_gib_batches.drain(..) {
            delete_gpu_batch(&mut self.gpu, &b);
        }
        for b in self.fallback_casing_batches.drain(..) {
            delete_gpu_batch(&mut self.gpu, &b);
        }
        for (_, tex) in self.textures.drain() {
            if tex.kind != TexStorageKind::Missing && tex.id != self.missing_tex {
                self.gpu.destroy_texture(tex.id);
            }
        }
        self.hud.destroy(&mut self.gpu);
        self.gpu.destroy_texture(self.video_tex);
        self.gpu.destroy_texture(self.white_tex);
        self.gpu.destroy_texture(self.missing_tex);
        self.gpu.destroy_texture(self.flat_normal_tex);
        self.gpu.destroy_texture(self.black_tex);
        self.gpu.destroy_texture(self.white_shadow_tex);
        self.gpu.destroy_texture(self.procedural_water_noise_tex);
        self.gpu.destroy_texture(self.procedural_bullet_decal_tex);
        self.gpu.destroy_texture(self.procedural_blood_decal_tex);
        self.gpu.destroy_buffer(self.vfx_vbo);
        self.gpu.destroy_buffer(self.decal_vbo);
        self.gpu.destroy_buffer(self.particle_quad_vbo);
        self.gpu.destroy_buffer(self.particle_quad_ebo);
        for pb in self.particle_inst_vbos.drain(..) {
            self.gpu.destroy_buffer(pb);
        }
        self.gpu.destroy_buffer(self.skyline_vbo);
        self.gpu.destroy_buffer(self.skyline_ebo);
        self.pipelines.destroy(&mut self.gpu);
    }
}

/// Decode independent textures while the render thread uploads completed mip
/// chains. At most one payload per worker, one per queue slot and the one being
/// uploaded are live. The cache is fully populated before scene meshes bind it.
fn stream_texture_uploads<T: Send>(
    paths: &[&str],
    workers: usize,
    decode: impl Fn(&str) -> T + Sync,
    mut upload: impl FnMut(&str, T),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::sync_channel;

    if workers <= 1 || paths.len() < 4 {
        for &path in paths {
            upload(path, decode(path));
        }
        return;
    }

    // Claim work dynamically so one group of large textures cannot hold up the
    // rest. Keep all GPU calls on the caller, including the missing-texture path.
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (tx, rx) = sync_channel(workers);
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let decode = &decode;
            scope.spawn(move || {
                while let Some(&path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if tx.send((path, decode(path))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (path, data) in rx {
            upload(path, data);
        }
    });
}

fn decode_texture_payload(
    path: &str,
    vfs: &Vfs,
    tex_pack: Option<&TexturePack>,
    max_tex: u32,
    compact_tex: bool,
    supports_etc2: bool,
) -> Option<DecodedTexPayload> {
    // 1. Prefer pre-baked mip-chained ETC2 archive (`textures.obtex`) when available.
    if let Some(pack) = tex_pack {
        if let Ok(enc) = pack.read(path) {
            if supports_etc2 {
                return Some(DecodedTexPayload::Etc2Compressed(enc));
            }
            let etc2_bytes = enc.data.len();
            let mut mips = Vec::with_capacity(enc.mip_count as usize);
            let mut vram_bytes = 0usize;
            for level in 0..enc.mip_count {
                if let Some((mw, mh, slice)) = enc.mip_slice(level) {
                    let rgba = decode_etc2_rgba(slice, mw, mh, enc.format);
                    vram_bytes += rgba.len();
                    mips.push((mw, mh, rgba));
                }
            }
            if !mips.is_empty() {
                return Some(DecodedTexPayload::Etc2DecodedMips {
                    format: enc.format,
                    etc2_bytes,
                    vram_bytes,
                    mips,
                });
            }
        }
    }

    // 2. Fallback to raw DDS inside BSA/loose VFS.
    let bytes = vfs.read(path).ok()?;
    let img = decode_dds(&bytes, max_tex).ok()?;
    let vram_bytes = img.estimated_gpu_bytes(compact_tex, true);
    if compact_tex && !img.has_alpha {
        Some(DecodedTexPayload::Rgb565 {
            width: img.width,
            height: img.height,
            pixels: img.to_rgb565(),
            vram_bytes,
        })
    } else {
        Some(DecodedTexPayload::Rgba8 {
            width: img.width,
            height: img.height,
            pixels: img.rgba,
            vram_bytes,
        })
    }
}

fn actor_pose_model_matrix(
    actor: &GpuActorGroup,
    pose: &ActorRenderPose,
    time_sec: f32,
) -> Mat4 {
    // Only apply procedural sway/breathe fallback when the actor is NOT driven by real `.kf` skinning.
    let (sway, breathe, speak_pitch, speak_yaw) = if pose.alive {
        if !pose.kf_animated {
            (
                (time_sec * 0.85 + actor.phase).sin() * 2.2_f32.to_radians(),
                (time_sec * 1.75 + actor.phase).sin() * 0.50,
                pose.speaking_nod,
                pose.speaking_turn,
            )
        } else {
            // Subtle torso cadence complementing the skeletal Bip01 Head/Neck/Spine2 speaking nod.
            (0.0, 0.0, pose.speaking_nod * 0.25, pose.speaking_turn * 0.25)
        }
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let rot = Mat3::from_refr_euler(
        pose.death_pitch + pose.pitch_rad + speak_pitch,
        pose.roll_rad + if pose.alive { pose.speaking_roll * if pose.kf_animated { 0.25 } else { 1.0 } } else { 0.0 },
        pose.yaw_rad + sway + speak_yaw,
    );
    let eff_scale = if pose.ash_pile_kind > 0 {
        actor.transform.scale * pose.scale.clamp(0.1, 10.0) * 0.28
    } else {
        actor.transform.scale * pose.scale.clamp(0.1, 10.0)
    };
    Mat4::from_transform(&Transform {
        translation: Vec3::new(
            pose.translation.x,
            pose.translation.y,
            pose.translation.z + breathe,
        ),
        rotation: rot,
        scale: eff_scale,
    })
}

fn actor_idle_model_matrix(actor: &GpuActorGroup, time_sec: f32) -> Mat4 {
    let sway = (time_sec * 0.85 + actor.phase).sin() * 2.4_f32.to_radians();
    let breathe = (time_sec * 1.75 + actor.phase).sin() * 0.55;
    let rot = Mat3::from_axis_angle(Vec3::Z, sway).mul_mat3(&actor.transform.rotation);
    Mat4::from_transform(&Transform {
        translation: Vec3::new(
            actor.transform.translation.x,
            actor.transform.translation.y,
            actor.transform.translation.z + breathe,
        ),
        rotation: rot,
        scale: actor.transform.scale,
    })
}

const _: () = assert!(size_of::<Vertex>() == 36);

#[inline]
fn vertex_slice_bytes(verts: &[Vertex]) -> &[u8] {
    // SAFETY: `openbryo_world::Vertex` is `#[repr(C)]` containing `[f32; 3]`, `[f32; 3]`,
    // `[f32; 2]`, and `[u8; 4]` (12 + 12 + 8 + 4 = 36 bytes, zero padding).
    unsafe { std::slice::from_raw_parts(verts.as_ptr() as *const u8, std::mem::size_of_val(verts)) }
}

const fn trilinear_sampler(clamp_edge: bool) -> SamplerDesc {
    let wrap = if clamp_edge {
        Wrap::ClampToEdge
    } else {
        Wrap::Repeat
    };
    SamplerDesc {
        min_filter: Filter::Linear,
        mag_filter: Filter::Linear,
        mip_filter: Some(Filter::Linear),
        wrap_u: wrap,
        wrap_v: wrap,
    }
}

fn delete_gpu_batch(gpu: &mut GfxDevice, b: &GpuBatch) {
    gpu.destroy_buffer(b.ebo);
    gpu.destroy_buffer(b.vbo);
    if b.skin_src_vbo.is_valid() {
        gpu.destroy_buffer(b.skin_src_vbo);
    }
    if b.skin_weights_vbo.is_valid() {
        gpu.destroy_buffer(b.skin_weights_vbo);
    }
}

fn apply_actor_bone_palettes(
    actor: &mut GpuActorGroup,
    palettes: &[Option<Vec<[[f32; 4]; 3]>>],
) {
    actor.use_cpu_skin = false;
    if actor.bone_palettes.len() != actor.batches.len() {
        actor.bone_palettes.resize(actor.batches.len(), None);
    }
    for (bi, pal_opt) in palettes.iter().enumerate() {
        if bi >= actor.bone_palettes.len() {
            break;
        }
        let Some(bones) = pal_opt else {
            actor.bone_palettes[bi] = None;
            continue;
        };
        if bones.is_empty() || bones.len() > MAX_SKIN_BONES {
            actor.bone_palettes[bi] = None;
            continue;
        }
        let mut u = SkinBonesUniforms::default();
        for (k, mat) in bones.iter().take(MAX_SKIN_BONES).enumerate() {
            u.mats[k * 3] = mat[0];
            u.mats[k * 3 + 1] = mat[1];
            u.mats[k * 3 + 2] = mat[2];
        }
        actor.bone_palettes[bi] = Some(u);
    }
}

/// Build a rock-steady perspective spot shadow view-projection matrix anchored at an interior
/// `LIGH`'s 3D world position aimed downward (`-Z`, gently biased toward nearby room light centroid
/// for wall sconces so it never swims as the camera rotates).
fn compute_interior_spot_shadow_matrix(
    light_pos: Vec3,
    light_radius: f32,
    all_lights: &[PointLight],
) -> (Mat4, f32) {
    let mut bias_xy = Vec3::ZERO;
    let mut count = 0.0f32;
    for other in all_lights {
        let dx = other.pos.x - light_pos.x;
        let dy = other.pos.y - light_pos.y;
        if dx * dx + dy * dy < 700.0 * 700.0 {
            bias_xy.x += dx;
            bias_xy.y += dy;
            count += 1.0;
        }
    }
    let horiz = if count > 1.0 {
        let ax = bias_xy.x / count;
        let ay = bias_xy.y / count;
        let hlen = (ax * ax + ay * ay).sqrt();
        if hlen > 20.0 {
            let scale = (hlen * 0.25).min(45.0) / hlen;
            Vec3::new(ax * scale, ay * scale, 0.0)
        } else {
            Vec3::ZERO
        }
    } else {
        Vec3::ZERO
    };
    let target = light_pos.add(Vec3::new(horiz.x, horiz.y, -160.0));
    let view = Mat4::look_at(light_pos, target, Vec3::Y);
    let z_far = light_radius.clamp(250.0, 1200.0);
    let proj = Mat4::perspective(124.0_f32.to_radians(), 1.0, 20.0, z_far);
    (proj.mul(&view), z_far)
}

/// Build a texel-snapped orthographic sun shadow view-projection matrix centered on `cam_pos`
/// so shadow edges stay rock-steady with zero shimmering during camera movement.
fn compute_sun_shadow_matrix(cam_pos: Vec3, sun_dir: Vec3, half_extent: f32, res: u32) -> Mat4 {
    let dir = sun_dir.normalize_or_z();
    let up = if dir.z.abs() > 0.96 { Vec3::Y } else { Vec3::Z };
    // Light looks from `center + dir * 4000` toward `center`, so forward = -dir.
    let f = dir.scale(-1.0).normalize_or_z();
    let s = f.cross(up).normalize_or_z();
    let u = s.cross(f);
    let texel_world = (2.0 * half_extent) / (res.max(1) as f32);
    let sx = (s.dot(cam_pos) / texel_world).floor() * texel_world;
    let sy = (u.dot(cam_pos) / texel_world).floor() * texel_world;
    let sz = f.dot(cam_pos);
    let snapped_center = s.scale(sx).add(u.scale(sy)).add(f.scale(sz));
    let eye = snapped_center.add(dir.scale(4000.0));
    let view = Mat4::look_at(eye, snapped_center, up);
    let proj = Mat4::ortho(-half_extent, half_extent, -half_extent, half_extent, 100.0, 8100.0);
    proj.mul(&view)
}

fn upload_solid_rgba_nearest(gpu: &mut GfxDevice, rgba: [u8; 4]) -> Result<TextureId, String> {
    gpu.create_texture(&TextureDesc {
        width: 1,
        height: 1,
        format: TextureFormat::Rgba8,
        sampler: SamplerDesc::nearest_clamp(),
        mips: &[TextureMip {
            width: 1,
            height: 1,
            data: &rgba,
        }],
        generate_mipmaps: false,
        label: "solid_rgba_nearest",
    })
}

/// Generate a seamless tileable `128×128` procedural tangent-space water ripple normal texture
/// used as the automatic fallback whenever a `WATR` record's `noise_tex` is absent.
fn upload_procedural_water_noise(gpu: &mut GfxDevice) -> Result<TextureId, String> {
    const N: usize = 128;
    let tau = std::f32::consts::TAU;
    let mut heights = vec![0.0f32; N * N];
    for y in 0..N {
        let v = (y as f32) / (N as f32) * tau;
        for x in 0..N {
            let u = (x as f32) / (N as f32) * tau;
            let h = (u * 2.0 + v).sin() * 0.35
                + (u * 3.0 - v * 2.0).cos() * 0.28
                + (u * 5.0 + v * 4.0).sin() * 0.18
                + (u * 7.0 - v * 6.0).cos() * 0.12
                + (u * 11.0 + v * 9.0).sin() * 0.07;
            heights[y * N + x] = h;
        }
    }
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        let ym = (y + N - 1) % N;
        let yp = (y + 1) % N;
        for x in 0..N {
            let xm = (x + N - 1) % N;
            let xp = (x + 1) % N;
            let dx = (heights[y * N + xp] - heights[y * N + xm]) * 1.65;
            let dy = (heights[yp * N + x] - heights[ym * N + x]) * 1.65;
            let n = Vec3::new(-dx, -dy, 1.0).normalize_or_z();
            let off = (y * N + x) * 4;
            rgba[off] = ((n.x * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[off + 1] = ((n.y * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[off + 2] = ((n.z * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[off + 3] = 255;
        }
    }
    gpu.create_texture(&TextureDesc {
        width: N as u32,
        height: N as u32,
        format: TextureFormat::Rgba8,
        sampler: SamplerDesc::linear_repeat_mips(),
        mips: &[TextureMip {
            width: N as u32,
            height: N as u32,
            data: &rgba,
        }],
        generate_mipmaps: true,
        label: "procedural_water_noise",
    })
}

/// Procedural `64×64` bullet-hole / crater fallback decal texture when `TXST::diffuse` is absent.
fn upload_procedural_bullet_decal(gpu: &mut GfxDevice) -> Result<TextureId, String> {
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        let ny = (y as f32 + 0.5) / (N as f32) * 2.0 - 1.0;
        for x in 0..N {
            let nx = (x as f32 + 0.5) / (N as f32) * 2.0 - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let ang = ny.atan2(nx);
            let crack = ((ang * 7.0).sin().abs().powf(6.0) + (ang * 11.0 + 1.1).cos().abs().powf(8.0))
                * 0.22;
            let off = (y * N + x) * 4;
            if r < 0.28 {
                // Dark central bullet impact hole
                rgba[off] = 18;
                rgba[off + 1] = 16;
                rgba[off + 2] = 15;
                rgba[off + 3] = 242;
            } else if r < 0.85 {
                let ring = 1.0 - ((r - 0.28) / 0.57).clamp(0.0, 1.0);
                let rim = ((r - 0.34).abs() * 8.0).min(1.0);
                let lum = (38.0 + (1.0 - rim) * 65.0 - crack * 50.0).clamp(15.0, 140.0) as u8;
                let alpha = ((ring * ring * 0.88 + crack * ring * 0.65).clamp(0.0, 1.0) * 255.0)
                    .round() as u8;
                rgba[off] = lum;
                rgba[off + 1] = (lum as f32 * 0.94) as u8;
                rgba[off + 2] = (lum as f32 * 0.86) as u8;
                rgba[off + 3] = alpha;
            }
        }
    }
    gpu.create_texture(&TextureDesc {
        width: N as u32,
        height: N as u32,
        format: TextureFormat::Rgba8,
        sampler: SamplerDesc::linear_clamp(),
        mips: &[TextureMip {
            width: N as u32,
            height: N as u32,
            data: &rgba,
        }],
        generate_mipmaps: false,
        label: "procedural_bullet_decal",
    })
}

/// Procedural `64×64` organic crimson blood-splatter fallback decal texture.
fn upload_procedural_blood_decal(gpu: &mut GfxDevice) -> Result<TextureId, String> {
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        let ny = (y as f32 + 0.5) / (N as f32) * 2.0 - 1.0;
        for x in 0..N {
            let nx = (x as f32 + 0.5) / (N as f32) * 2.0 - 1.0;
            let r = (nx * nx + ny * ny).sqrt();
            let ang = ny.atan2(nx);
            let lobe = 0.62
                + 0.16 * (ang * 5.0).sin()
                + 0.11 * (ang * 9.0 + 0.7).cos()
                + 0.08 * (ang * 13.0 - 0.4).sin();
            let off = (y * N + x) * 4;
            if r < lobe {
                let t = (1.0 - r / lobe).clamp(0.0, 1.0);
                let edge = (t * 3.2).clamp(0.0, 1.0);
                rgba[off] = (115.0 + t * 55.0).clamp(0.0, 255.0) as u8;
                rgba[off + 1] = (10.0 + t * 14.0) as u8;
                rgba[off + 2] = (10.0 + t * 12.0) as u8;
                rgba[off + 3] = (edge * 235.0).round() as u8;
            }
        }
    }
    gpu.create_texture(&TextureDesc {
        width: N as u32,
        height: N as u32,
        format: TextureFormat::Rgba8,
        sampler: SamplerDesc::linear_clamp(),
        mips: &[TextureMip {
            width: N as u32,
            height: N as u32,
            data: &rgba,
        }],
        generate_mipmaps: false,
        label: "procedural_blood_decal",
    })
}

fn upload_water_planes(
    gpu: &mut GfxDevice,
    primary: Option<WaterPlane>,
    extras: &[WaterPlane],
) -> Option<GpuWater> {
    let count = usize::from(primary.is_some()) + extras.len();
    if count == 0 {
        return None;
    }
    let mut verts: Vec<[f32; 3]> = Vec::with_capacity(count * 6);
    for wp in primary.into_iter().chain(extras.iter().copied()) {
        let z = wp.height;
        verts.extend_from_slice(&[
            [wp.min_x, wp.min_y, z],
            [wp.max_x, wp.min_y, z],
            [wp.max_x, wp.max_y, z],
            [wp.min_x, wp.min_y, z],
            [wp.max_x, wp.max_y, z],
            [wp.min_x, wp.max_y, z],
        ]);
    }
    let vbo = gpu
        .create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: BufferUsage::Immutable,
            size: 0,
            data: Some(slice_as_bytes(&verts)),
            label: "water_vbo",
        })
        .ok()?;
    Some(GpuWater {
        vbo,
        vertex_count: verts.len() as u32,
    })
}

fn upload_solid_rgba(gpu: &mut GfxDevice, rgba: [u8; 4]) -> Result<TextureId, String> {
    gpu.create_texture(&TextureDesc {
        width: 1,
        height: 1,
        format: TextureFormat::Rgba8,
        sampler: SamplerDesc::linear_clamp(),
        mips: &[TextureMip {
            width: 1,
            height: 1,
            data: &rgba,
        }],
        generate_mipmaps: false,
        label: "solid_rgba",
    })
}

fn upload_mesh(gpu: &mut GfxDevice, verts: &[Vertex], indices: &[u32]) -> (BufferId, BufferId) {
    upload_mesh_usage(gpu, verts, indices, BufferUsage::Immutable)
}

fn upload_mesh_usage(
    gpu: &mut GfxDevice,
    verts: &[Vertex],
    indices: &[u32],
    vbo_usage: BufferUsage,
) -> (BufferId, BufferId) {
    let vbo = gpu
        .create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: vbo_usage,
            size: 0,
            data: if verts.is_empty() {
                None
            } else {
                Some(vertex_slice_bytes(verts))
            },
            label: "mesh_vbo",
        })
        .unwrap_or(BufferId::INVALID);
    let ebo = gpu
        .create_buffer(&BufferDesc {
            kind: BufferKind::Index,
            usage: BufferUsage::Immutable,
            size: 0,
            data: if indices.is_empty() {
                None
            } else {
                Some(slice_as_bytes(indices))
            },
            label: "mesh_ebo",
        })
        .unwrap_or(BufferId::INVALID);
    (vbo, ebo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_uploads_stay_bounded_on_render_thread_including_missing_entries() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let render_thread = std::thread::current().id();
        let names: Vec<_> = (0..256).map(|n| n.to_string()).collect();
        let paths: Vec<_> = names.iter().map(String::as_str).collect();
        for workers in [1, 4] {
            let live = AtomicUsize::new(0);
            let mut uploads = HashSet::new();
            let limit = if workers == 1 { 1 } else { 2 * workers + 1 };
            stream_texture_uploads(
                &paths,
                workers,
                |path| {
                    assert!(live.fetch_add(1, Ordering::SeqCst) < limit);
                    (path != "0").then(|| path.to_owned())
                },
                |path, payload| {
                    assert_eq!(std::thread::current().id(), render_thread);
                    assert_eq!(payload.as_deref(), (path != "0").then_some(path));
                    assert!(uploads.insert(path.to_owned()));
                    live.fetch_sub(1, Ordering::SeqCst);
                },
            );
            assert_eq!(uploads.len(), paths.len());
            assert_eq!(live.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn mojave_time_of_day_transitions_cleanly() {
        let noon = MojaveEnvironment::from_hour(12.5);
        let sunset = MojaveEnvironment::from_hour(18.5);
        let night = MojaveEnvironment::from_hour(23.0);

        assert!(noon.sun_dir.z > 0.7);
        assert_eq!(noon.night_factor, 0.0);
        // Golden sunset has strongly warmer red channel than blue
        assert!(sunset.sun_color[0] > sunset.sun_color[2] * 2.0);
        // Night enables starfield & moon
        assert!(night.night_factor > 0.9);
        assert_eq!(MojaveEnvironment::format_clock(15.5), "15:30");
    }

    #[test]
    fn distance_culling_respects_unlimited_and_scaled_thresholds() {
        let aabb = Aabb {
            min: Vec3::new(2400.0, -20.0, -20.0),
            max: Vec3::new(2440.0, 20.0, 20.0),
        };
        let cam = Vec3::ZERO;
        // Unlimited (0.0) never culls
        assert!(!should_distance_cull(cam, &aabb, 0.0, 1.0));
        // Small clutter threshold (1800u) culls at 2400u
        assert!(should_distance_cull(cam, &aabb, 1800.0, 1.0));
        // Medium prop threshold (4800u) keeps visible at 2400u, culls when scaled to 0.4
        assert!(!should_distance_cull(cam, &aabb, 4800.0, 1.0));
        assert!(should_distance_cull(cam, &aabb, 4800.0, 0.4));
    }

    #[test]
    fn backdrop_cover_crop_preserves_aspect_and_stays_in_uv_bounds() {
        // 1024x512 FNV widescreen backdrop (16:9 authored) on 640x480 (4:3) crops horizontally
        let (sc_43, off_43) = compute_backdrop_uv_rect(1024, 512, 640, 480, 0.0);
        assert!(sc_43[0] < 0.78 && sc_43[0] > 0.70, "expected ~0.75 x scale, got {:?}", sc_43);
        assert!((sc_43[1] - 1.0).abs() < 0.01);
        assert!(off_43[0] > 0.10 && off_43[0] + sc_43[0] <= 1.001);

        // 1024x512 on 1280x720 (16:9) fills full frame cleanly with Ken Burns zoom inside [0, 1]
        for phase in [0.0f32, 3.0, 7.5, 14.0] {
            let (sc, off) = compute_backdrop_uv_rect(1024, 512, 1280, 720, phase);
            assert!(off[0] >= 0.0 && off[1] >= 0.0);
            assert!(off[0] + sc[0] <= 1.001 && off[1] + sc[1] <= 1.001);
        }
    }

    #[test]
    fn mojave_skyline_lucky38_bearing_and_triangle_budget() {
        let gs_bearing = compute_lucky38_bearing_deg(-71680.0, 2048.0);
        assert!(
            (20.0..=45.0).contains(&gs_bearing),
            "Lucky 38 bearing from Goodsprings should be NNE (~30 deg), got {gs_bearing}"
        );
        let cem_bearing = compute_lucky38_bearing_deg(-63000.0, 14000.0);
        assert!(
            (20.0..=45.0).contains(&cem_bearing),
            "Lucky 38 bearing from Cemetery should be NNE, got {cem_bearing}"
        );

        for hour in [6.0f32, 12.5, 18.8, 23.0] {
            let env = MojaveEnvironment::from_hour(hour);
            let (verts, indices) = build_mojave_skyline_mesh(&env, gs_bearing);
            let tris = indices.len() / 3;
            assert!(
                tris > 400 && tris < 2500,
                "skyline tris={tris} must fit <2500 budget"
            );
            assert!(
                verts.iter().all(|v| v.pos.iter().all(|c| c.is_finite())),
                "all skyline vertices must be finite at hour {hour}"
            );
            assert!(
                indices.iter().all(|&i| (i as usize) < verts.len()),
                "all skyline indices must be in bounds"
            );
        }
    }

    #[test]
    fn world_vfx_emits_thin_tracers_sparks_and_blood_in_single_batch() {
        let vfx = WorldVfxFrame {
            tracers: vec![TracerVfx {
                start: Vec3::new(0.0, 0.0, 60.0),
                end: Vec3::new(0.0, 420.0, 62.0),
                color: [1.0, 0.85, 0.4],
                alpha: 0.9,
            }],
            dynamites: Vec::new(),
            explosions: Vec::new(),
            impacts: vec![
                ImpactVfx {
                    pos: Vec3::new(15.0, 320.0, 58.0),
                    normal: Vec3::new(0.0, -1.0, 0.1),
                    kind: ImpactKind::Spark,
                    progress: 0.25,
                    alpha: 0.85,
                },
                ImpactVfx {
                    pos: Vec3::new(-18.0, 260.0, 74.0),
                    normal: Vec3::new(0.0, -1.0, 0.0),
                    kind: ImpactKind::Blood,
                    progress: 0.35,
                    alpha: 0.9,
                },
            ],
        };
        let verts = build_world_vfx_vertices(Vec3::ZERO, Vec3::X, Vec3::Z, &vfx);
        assert_eq!(verts.len() % 3, 0);
        assert!(
            verts.len() >= 180,
            "expected tracer + spark + blood verts, got {}",
            verts.len()
        );
        assert!(verts.iter().all(|v| v.pos.iter().all(|c| c.is_finite())));
        assert!(
            verts.iter().any(|v| v.color[0] > 120 && v.color[1] < 30 && v.color[2] < 30),
            "blood burst must emit rich crimson vertices"
        );
    }

    #[test]
    fn ligh_four_waveforms_match_bethesda_ranges_and_warm_dip_tint() {
        let mut min_i = [f32::INFINITY; 4];
        let mut max_i = [f32::NEG_INFINITY; 4];
        let mut min_r = [f32::INFINITY; 4];
        let mut max_r = [f32::NEG_INFINITY; 4];
        let mut saw_warm_shift = false;
        let flags = [
            LIGH_FLAG_FLICKER,
            LIGH_FLAG_FLICKER_SLOW,
            LIGH_FLAG_PULSE,
            LIGH_FLAG_PULSE_SLOW,
        ];
        for step in 0..800 {
            let t = step as f32 * 0.015;
            for (k, &f) in flags.iter().enumerate() {
                let (im, rm, cm) = eval_light_modulation(f, t, 0.4);
                min_i[k] = min_i[k].min(im);
                max_i[k] = max_i[k].max(im);
                min_r[k] = min_r[k].min(rm);
                max_r[k] = max_r[k].max(rm);
                if k == 0 && cm[1] < 0.99 && cm[2] < cm[1] {
                    saw_warm_shift = true;
                }
            }
        }
        // Flicker: [0.76..1.14], radius [0.95..1.05], subtle warm dip
        assert!(min_i[0] >= 0.759 && max_i[0] <= 1.141 && max_i[0] - min_i[0] > 0.25);
        assert!(min_r[0] >= 0.949 && max_r[0] <= 1.051 && max_r[0] - min_r[0] > 0.06);
        assert!(saw_warm_shift, "Flicker dips must shift tint slightly warmer");
        // FlickerSlow: [0.84..1.08], radius [0.97..1.03]
        assert!(min_i[1] >= 0.839 && max_i[1] <= 1.081 && max_i[1] - min_i[1] > 0.18);
        assert!(min_r[1] >= 0.969 && max_r[1] <= 1.031);
        // Pulse: [0.42..1.06]
        assert!(min_i[2] >= 0.419 && min_i[2] < 0.45 && max_i[2] > 1.03 && max_i[2] <= 1.061);
        // PulseSlow: [0.55..1.05]
        assert!(min_i[3] >= 0.549 && min_i[3] < 0.58 && max_i[3] > 1.02 && max_i[3] <= 1.051);
        // Steady light: exact unity
        assert_eq!(eval_light_modulation(0, 3.2, 1.0), (1.0, 1.0, [1.0, 1.0, 1.0]));
    }

    #[test]
    fn viewmodel_spring_recoil_overshoots_converges_and_ads_smoothstep_attenuates() {
        let mut spring = ViewmodelFeelSpring::default();
        let mut vm = ViewmodelAnim::default();
        let punch = spring.trigger_shot(1.0, false);
        assert!((0.8..=2.2).contains(&punch), "camera punch={punch}");

        let mut peak_recoil = 0.0f32;
        let mut min_pitch = 0.0f32;
        let mut total_recovered = 0.0f32;
        for _ in 0..160 {
            total_recovered += spring.step(0.01, 0.0, false, &mut vm);
            peak_recoil = peak_recoil.max(spring.recoil_pos);
            min_pitch = min_pitch.min(spring.recoil_pitch);
        }
        assert!(peak_recoil > 0.4, "spring recoil should kick strongly, peak={peak_recoil}");
        assert!(
            min_pitch < -0.03,
            "underdamped spring (k=140, c=18, zeta=0.76) should subtly overshoot negative on settle, min_pitch={min_pitch}"
        );
        assert!(
            spring.recoil_pos.abs() < 0.01 && spring.recoil_pitch.abs() < 0.05,
            "spring must converge to rest: pos={}, pitch={}",
            spring.recoil_pos,
            spring.recoil_pitch
        );
        assert!(
            (total_recovered - punch * 0.65).abs() < 0.05,
            "camera pitch should recover ~65% ({:.2}), got {:.2}",
            punch * 0.65,
            total_recovered
        );

        // ADS smoothstep attenuation reduces hip sway/bob by 80% when aiming down sights.
        let cam = Camera {
            pos: Vec3::ZERO,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_y_deg: 68.0,
            z_near: 1.0,
            z_far: 500.0,
        };
        let hip_anim = ViewmodelAnim {
            bob_phase: 0.0,
            bob_amount: 1.0,
            sway: [1.5, 0.0],
            aim_blend: 0.0,
            rig_cam_inv: Some(Transform::IDENTITY),
            rig_weapon_world: Some(Transform::IDENTITY),
            ..Default::default()
        };
        let ads_anim = ViewmodelAnim {
            aim_blend: 1.0,
            ..hip_anim
        };
        let (hip_h, _) = compute_viewmodel_transforms(None, &cam, hip_anim);
        let (ads_h, _) = compute_viewmodel_transforms(None, &cam, ads_anim);
        let hip_x = hip_h.unwrap().translation.x.abs();
        let ads_x = ads_h.unwrap().translation.x.abs();
        assert!(
            ads_x < hip_x * 0.25,
            "ADS must attenuate lateral bob+sway by 80%: hip={hip_x:.3}, ads={ads_x:.3}"
        );
    }
}
