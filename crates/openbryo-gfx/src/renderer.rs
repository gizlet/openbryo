//! Static-batch + dynamic-actor OpenGL 3.3 / GLES 3.0 renderer with compact RGB565 textures,
//! 8 active point lights, dynamic Mojave sky/time-of-day, animated water, crisp 2D HUD,
//! exact VRAM accounting, frustum culling, and offscreen PPM screenshots.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::os::raw::c_void;
use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::lod::{LodTileKey, LodTileKind};
use openbryo_formats::math::{Aabb, Frustum, Mat3, Mat4, Transform, Vec3};
use openbryo_formats::nif::{parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions};
#[cfg(target_os = "macos")]
use openbryo_pack::etc2::decode_etc2_rgba;
#[cfg(not(target_os = "macos"))]
use openbryo_pack::etc2::EncodedEtc2Texture;
use openbryo_pack::etc2::Etc2Format;
use openbryo_pack::oblod::LodPack;
use openbryo_pack::obmsh::MeshPack;
use openbryo_pack::obtex::TexturePack;
use openbryo_world::lod::{WorldLodManager, LOD_MAX_ACTIVE_TILES, LOD_MAX_MEMORY_BYTES};
use openbryo_world::rpg::ActorRenderPose;
use openbryo_world::scene::{PointLight, Scene, WaterPlane};
use openbryo_world::{AlphaMode, Vertex};

use crate::font::FontConfig;
use crate::gl::*;
use crate::hud::{HudRenderer, HudState, LoadingUiState, UiOverlay};
use crate::i18n::UiLang;
use crate::shader::{
    BackdropProgram, BlitProgram, SkyProgram, WaterProgram, WorldProgram, MAX_POINT_LIGHTS,
};

/// Cap persistent cross-cell GPU texture cache strictly (`<= 64 MiB` on Linux handhelds,
/// `<= 96 MiB` on macOS) with real `glDeleteTextures` eviction on tile/cell transitions.
#[cfg(target_os = "linux")]
pub const MAX_TEXTURE_CACHE_BYTES: usize = 64 * 1024 * 1024;
#[cfg(not(target_os = "linux"))]
pub const MAX_TEXTURE_CACHE_BYTES: usize = 96 * 1024 * 1024;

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

        Self {
            sun_dir,
            light_dir,
            moon_dir,
            sun_color: lerp3(a.sun, b.sun),
            ambient_color: lerp3(a.amb, b.amb),
            sky_top: lerp3(a.top, b.top),
            sky_mid: lerp3(a.mid, b.mid),
            sky_horizon: lerp3(a.hor, b.hor),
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
        Self {
            sun_dir: base.sun_dir,
            light_dir: base.light_dir,
            moon_dir: base.moon_dir,
            sun_color: w.sun_color,
            ambient_color: w.ambient_color,
            sky_top: w.sky_top,
            sky_mid: w.sky_mid,
            sky_horizon: w.sky_horizon,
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
    pub hidden_refs: &'a HashSet<u32>,
    pub viewmodel: ViewmodelAnim,
    pub vfx: Option<&'a WorldVfxFrame>,
    pub hud: Option<&'a HudState>,
    pub weather_env: Option<MojaveEnvironment>,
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

struct GpuBatch {
    vao: GLuint,
    vbo: GLuint,
    ebo: GLuint,
    vertex_count: usize,
    index_count: GLsizei,
    texture: GLuint,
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
}

struct GpuWorldItem {
    form_id: u32,
    aabb: Aabb,
    batches: Vec<GpuBatch>,
}

struct GpuViewmodel {
    model_path: String,
    batches: Vec<GpuBatch>,
    local_center: Vec3,
    norm_scale: f32,
    /// Rotation aligning the NIF weapon barrel to +Y (camera forward) and top to +Z (camera up).
    align_rot: Mat3,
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

struct CachedTexture {
    id: GLuint,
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
    #[cfg(not(target_os = "macos"))]
    Etc2Compressed(EncodedEtc2Texture),
    #[cfg(target_os = "macos")]
    Etc2DecodedMips {
        format: Etc2Format,
        etc2_bytes: usize,
        vram_bytes: usize,
        mips: Vec<(u32, u32, Vec<u8>)>,
    },
}

struct ScaleTarget {
    fbo: GLuint,
    color_tex: GLuint,
    depth_rb: GLuint,
    width: i32,
    height: i32,
}

struct GpuWater {
    vao: GLuint,
    vbo: GLuint,
    vertex_count: GLsizei,
}

struct GpuLodTile {
    vao: GLuint,
    vbo: GLuint,
    ebo: GLuint,
    index_count: GLsizei,
    tex_key: Option<String>,
    model: Mat4,
    aabb: Aabb,
    geom_bytes: usize,
    triangle_count: usize,
    is_terrain: bool,
}

struct GpuLodTexture {
    id: GLuint,
    bytes: usize,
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
    gl: Gl,
    world_opaque: WorldProgram,
    world_alpha: WorldProgram,
    sky_prog: SkyProgram,
    water_prog: WaterProgram,
    blit_prog: BlitProgram,
    backdrop_prog: BackdropProgram,
    hud: HudRenderer,
    empty_vao: GLuint,
    vfx_vao: GLuint,
    vfx_vbo: GLuint,
    skyline_vao: GLuint,
    skyline_vbo: GLuint,
    skyline_ebo: GLuint,
    skyline_cache: std::cell::Cell<(GLsizei, f32, f32)>,
    white_tex: GLuint,
    missing_tex: GLuint,
    video_tex: GLuint,
    video_tex_size: (u32, u32),
    textures: HashMap<String, CachedTexture>,
    cache_gen: u64,
    evicted_textures_total: usize,
    batches: Vec<GpuBatch>,
    actors: Vec<GpuActorGroup>,
    world_items: Vec<GpuWorldItem>,
    viewmodel: Option<GpuViewmodel>,
    scale_target: Option<ScaleTarget>,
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
    pub fn new(gl: Gl) -> Result<Self, String> {
        Self::new_with_font(gl, &FontConfig::default())
    }

    pub fn new_with_font(gl: Gl, font_cfg: &FontConfig) -> Result<Self, String> {
        let world_opaque = WorldProgram::build(&gl, false)?;
        let world_alpha = WorldProgram::build(&gl, true)?;
        let sky_prog = SkyProgram::build(&gl)?;
        let water_prog = WaterProgram::build(&gl)?;
        let blit_prog = BlitProgram::build(&gl)?;
        let backdrop_prog = BackdropProgram::build(&gl)?;
        let hud = HudRenderer::new_with_font(&gl, font_cfg)?;

        let mut empty_vao = 0;
        let mut vfx_vao = 0;
        let mut vfx_vbo = 0;
        let mut skyline_vao = 0;
        let mut skyline_vbo = 0;
        let mut skyline_ebo = 0;
        unsafe {
            (gl.GenVertexArrays)(1, &mut empty_vao);
            (gl.GenVertexArrays)(1, &mut vfx_vao);
            (gl.GenBuffers)(1, &mut vfx_vbo);
            (gl.BindVertexArray)(vfx_vao);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, vfx_vbo);
            let stride = size_of::<Vertex>() as GLsizei;
            (gl.EnableVertexAttribArray)(0);
            (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, stride, 0 as *const c_void);
            (gl.EnableVertexAttribArray)(1);
            (gl.VertexAttribPointer)(1, 3, GL_FLOAT, GL_FALSE, stride, 12 as *const c_void);
            (gl.EnableVertexAttribArray)(2);
            (gl.VertexAttribPointer)(2, 2, GL_FLOAT, GL_FALSE, stride, 24 as *const c_void);
            (gl.EnableVertexAttribArray)(3);
            (gl.VertexAttribPointer)(3, 4, GL_UNSIGNED_BYTE, GL_TRUE, stride, 32 as *const c_void);
            (gl.GenVertexArrays)(1, &mut skyline_vao);
            (gl.GenBuffers)(1, &mut skyline_vbo);
            (gl.GenBuffers)(1, &mut skyline_ebo);
            (gl.BindVertexArray)(skyline_vao);
            (gl.BindBuffer)(GL_ARRAY_BUFFER, skyline_vbo);
            (gl.BindBuffer)(GL_ELEMENT_ARRAY_BUFFER, skyline_ebo);
            (gl.EnableVertexAttribArray)(0);
            (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, stride, 0 as *const c_void);
            (gl.EnableVertexAttribArray)(1);
            (gl.VertexAttribPointer)(1, 3, GL_FLOAT, GL_FALSE, stride, 12 as *const c_void);
            (gl.EnableVertexAttribArray)(2);
            (gl.VertexAttribPointer)(2, 2, GL_FLOAT, GL_FALSE, stride, 24 as *const c_void);
            (gl.EnableVertexAttribArray)(3);
            (gl.VertexAttribPointer)(3, 4, GL_UNSIGNED_BYTE, GL_TRUE, stride, 32 as *const c_void);
            (gl.BindVertexArray)(0);
            (gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);
            (gl.PixelStorei)(GL_PACK_ALIGNMENT, 1);
            (gl.Enable)(GL_DEPTH_TEST);
            (gl.DepthFunc)(GL_LESS);
            (gl.FrontFace)(GL_CCW);
            (gl.CullFace)(GL_BACK);
        }

        let white_tex = upload_solid_rgba(&gl, [255, 255, 255, 255]);
        let missing_tex = upload_solid_rgba(&gl, [185, 175, 160, 255]);

        Ok(Self {
            gl,
            world_opaque,
            world_alpha,
            sky_prog,
            water_prog,
            blit_prog,
            backdrop_prog,
            hud,
            empty_vao,
            vfx_vao,
            vfx_vbo,
            skyline_vao,
            skyline_vbo,
            skyline_ebo,
            skyline_cache: std::cell::Cell::new((0, -100.0, -1000.0)),
            white_tex,
            missing_tex,
            video_tex: 0,
            video_tex_size: (0, 0),
            textures: HashMap::new(),
            cache_gen: 1,
            evicted_textures_total: 0,
            batches: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            viewmodel: None,
            scale_target: None,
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

    pub fn gl_info(&self) -> (String, String) {
        (
            self.gl.info_string(GL_RENDERER),
            self.gl.info_string(GL_VERSION),
        )
    }

    pub fn hud_font_name(&self) -> &str {
        self.hud.font_name()
    }

    pub fn hud_uses_ttf(&self) -> bool {
        self.hud.is_ttf()
    }

    /// Clear current cell geometry while preserving the cross-cell GPU texture cache.
    pub fn clear_scene(&mut self) {
        unsafe {
            for b in self.batches.drain(..) {
                delete_gpu_batch(&self.gl, &b);
            }
            for actor in self.actors.drain(..) {
                for b in &actor.batches {
                    delete_gpu_batch(&self.gl, b);
                }
            }
            for item in self.world_items.drain(..) {
                for b in &item.batches {
                    delete_gpu_batch(&self.gl, b);
                }
            }
            if let Some(w) = self.water.take() {
                (self.gl.DeleteBuffers)(1, &w.vbo);
                (self.gl.DeleteVertexArrays)(1, &w.vao);
            }
        }
        self.point_lights.clear();
        self.mem_stats.geometry_vram_bytes = 0;
    }

    /// Free all uploaded World LOD GPU buffers and diffuse textures (called on interior entry & `Drop`).
    pub fn clear_world_lod(&mut self) {
        unsafe {
            for (_, tile) in self.lod_tiles.drain() {
                (self.gl.DeleteBuffers)(1, &tile.ebo);
                (self.gl.DeleteBuffers)(1, &tile.vbo);
                (self.gl.DeleteVertexArrays)(1, &tile.vao);
                self.lod_evicted_tiles_total += 1;
            }
            for (_, tex) in self.lod_textures.drain() {
                if tex.id != 0 && tex.id != self.missing_tex && tex.id != self.white_tex {
                    (self.gl.DeleteTextures)(1, &tex.id);
                    self.lod_evicted_textures_total += 1;
                }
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
                unsafe {
                    (self.gl.DeleteBuffers)(1, &tile.ebo);
                    (self.gl.DeleteBuffers)(1, &tile.vbo);
                    (self.gl.DeleteVertexArrays)(1, &tile.vao);
                }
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
            let (vao, vbo, ebo) = upload_mesh(&self.gl, &data.vertices, &data.indices);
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
                    vao,
                    vbo,
                    ebo,
                    index_count: data.indices.len() as GLsizei,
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
                if tex.id != 0 && tex.id != self.missing_tex && tex.id != self.white_tex {
                    unsafe {
                        (self.gl.DeleteTextures)(1, &tex.id);
                    }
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
                unsafe {
                    (self.gl.DeleteBuffers)(1, &tile.ebo);
                    (self.gl.DeleteBuffers)(1, &tile.vbo);
                    (self.gl.DeleteVertexArrays)(1, &tile.vao);
                }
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
        let wrap = if clamp_edge {
            GL_CLAMP_TO_EDGE
        } else {
            GL_REPEAT
        };
        // 1. Prefer pre-baked ETC2 mip-chain from `world_lod.oblod`.
        if let Some(lp) = lod_pack {
            if let Ok(Some(enc)) = lp.read_texture(tex_key) {
                let mut id = 0u32;
                let bytes = unsafe {
                    (self.gl.GenTextures)(1, &mut id);
                    (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                    #[cfg(not(target_os = "macos"))]
                    let vbytes = {
                        let fmt = match enc.format {
                            Etc2Format::Rgb8 => GL_COMPRESSED_RGB8_ETC2,
                            Etc2Format::Rgba8Eac => GL_COMPRESSED_RGBA8_ETC2_EAC,
                        };
                        for lvl in 0..enc.mip_count {
                            if let Some((mw, mh, slice)) = enc.mip_slice(lvl) {
                                (self.gl.CompressedTexImage2D)(
                                    GL_TEXTURE_2D,
                                    lvl as GLint,
                                    fmt,
                                    mw as GLsizei,
                                    mh as GLsizei,
                                    0,
                                    slice.len() as GLsizei,
                                    slice.as_ptr() as *const c_void,
                                );
                            }
                        }
                        (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
                        (self.gl.TexParameteri)(
                            GL_TEXTURE_2D,
                            GL_TEXTURE_MAX_LEVEL,
                            enc.mip_count.saturating_sub(1) as GLint,
                        );
                        enc.data.len()
                    };
                    #[cfg(target_os = "macos")]
                    let vbytes = {
                        let mut tot = 0usize;
                        for lvl in 0..enc.mip_count {
                            if let Some((mw, mh, slice)) = enc.mip_slice(lvl) {
                                let rgba = decode_etc2_rgba(slice, mw, mh, enc.format);
                                tot += rgba.len();
                                (self.gl.TexImage2D)(
                                    GL_TEXTURE_2D,
                                    lvl as GLint,
                                    GL_RGBA8 as GLint,
                                    mw as GLsizei,
                                    mh as GLsizei,
                                    0,
                                    GL_RGBA,
                                    GL_UNSIGNED_BYTE,
                                    rgba.as_ptr() as *const c_void,
                                );
                            }
                        }
                        (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
                        (self.gl.TexParameteri)(
                            GL_TEXTURE_2D,
                            GL_TEXTURE_MAX_LEVEL,
                            enc.mip_count.saturating_sub(1) as GLint,
                        );
                        tot
                    };
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR);
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, wrap);
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, wrap);
                    vbytes
                };
                self.lod_textures
                    .insert(tex_key.to_string(), GpuLodTexture { id, bytes });
                return;
            }
        }
        // 2. Fallback to raw VFS DDS (capped at 128px for terrain LOD lean VRAM, 256px for buildings).
        if let Some(vfs) = vfs {
            let max_dim = if clamp_edge { 128 } else { 256 };
            if let Ok(raw) = vfs.read(tex_key) {
                if let Ok(img) = decode_dds(&raw, max_dim) {
                    let mut id = 0u32;
                    let bytes = (img.width as usize) * (img.height as usize) * 4;
                    unsafe {
                        (self.gl.GenTextures)(1, &mut id);
                        (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                        (self.gl.TexImage2D)(
                            GL_TEXTURE_2D,
                            0,
                            GL_RGBA8 as GLint,
                            img.width as GLsizei,
                            img.height as GLsizei,
                            0,
                            GL_RGBA,
                            GL_UNSIGNED_BYTE,
                            img.rgba.as_ptr() as *const c_void,
                        );
                        (self.gl.GenerateMipmap)(GL_TEXTURE_2D);
                        (self.gl.TexParameteri)(
                            GL_TEXTURE_2D,
                            GL_TEXTURE_MIN_FILTER,
                            GL_LINEAR_MIPMAP_LINEAR,
                        );
                        (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                        (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, wrap);
                        (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, wrap);
                    }
                    self.lod_textures
                        .insert(tex_key.to_string(), GpuLodTexture { id, bytes });
                    return;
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

        // 1. Collect all unique texture paths for this scene and parallel-load cache misses across CPU cores.
        let mut needed: HashSet<String> = HashSet::new();
        for b in &scene.batches {
            if let Some(p) = &b.texture_path {
                needed.insert(p.clone());
            }
        }
        for a in &scene.actors {
            for b in &a.batches {
                if let Some(p) = &b.texture_path {
                    needed.insert(p.clone());
                }
            }
        }
        for item in &scene.world_items {
            for b in &item.batches {
                if let Some(p) = &b.texture_path {
                    needed.insert(p.clone());
                }
            }
        }
        for tb in &scene.target_bottles {
            for b in &tb.batches {
                if let Some(p) = &b.texture_path {
                    needed.insert(p.clone());
                }
            }
        }
        self.preload_textures_parallel(&needed, vfs, tex_pack, max_tex, compact_tex);

        // 2. Upload static world batches
        for batch in &scene.batches {
            if batch.indices.is_empty() || batch.vertices.is_empty() {
                continue;
            }
            let texture = match batch.texture_path.as_deref() {
                Some(path) => self.get_or_upload_texture(path, vfs, tex_pack, max_tex, compact_tex),
                None => self.white_tex,
            };

            let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
            self.mem_stats.geometry_vram_bytes +=
                batch.vertices.len() * size_of::<Vertex>() + batch.indices.len() * size_of::<u32>();

            self.batches.push(GpuBatch {
                vao,
                vbo,
                ebo,
                vertex_count: batch.vertices.len(),
                index_count: batch.indices.len() as GLsizei,
                texture,
                alpha_mode: batch.alpha_mode,
                double_sided: batch.double_sided,
                unlit: batch.unlit,
                aabb: batch.aabb,
                max_draw_dist: batch.max_draw_dist,
            });
        }

        // 3. Upload actor groups (1:1 aligned with `scene.actors` & `actor.batches`, GL_DYNAMIC_DRAW
        //    so `.kf` skeletal re-skinning updates VBO vertices in-place via glBufferSubData)
        for actor in &scene.actors {
            let mut gpu_batches = Vec::with_capacity(actor.batches.len());
            for batch in &actor.batches {
                let texture = match batch.texture_path.as_deref() {
                    Some(path) => {
                        self.get_or_upload_texture(path, vfs, tex_pack, max_tex, compact_tex)
                    }
                    None => self.white_tex,
                };
                let (vao, vbo, ebo) =
                    upload_mesh_usage(&self.gl, &batch.vertices, &batch.indices, GL_DYNAMIC_DRAW);
                self.mem_stats.geometry_vram_bytes += batch.vertices.len() * size_of::<Vertex>()
                    + batch.indices.len() * size_of::<u32>();
                gpu_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    vertex_count: batch.vertices.len(),
                    index_count: batch.indices.len() as GLsizei,
                    texture,
                    alpha_mode: batch.alpha_mode,
                    double_sided: batch.double_sided,
                    unlit: batch.unlit,
                    aabb: batch.aabb,
                    max_draw_dist: batch.max_draw_dist,
                });
            }
            self.actors.push(GpuActorGroup {
                transform: actor.transform,
                aabb: actor.aabb,
                phase: actor.phase,
                batches: gpu_batches,
            });
        }

        // 4. Upload loose pickable world items
        for item in &scene.world_items {
            let mut gpu_batches = Vec::with_capacity(item.batches.len());
            for batch in &item.batches {
                if batch.indices.is_empty() || batch.vertices.is_empty() {
                    continue;
                }
                let texture = match batch.texture_path.as_deref() {
                    Some(path) => {
                        self.get_or_upload_texture(path, vfs, tex_pack, max_tex, compact_tex)
                    }
                    None => self.white_tex,
                };
                let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
                self.mem_stats.geometry_vram_bytes += batch.vertices.len() * size_of::<Vertex>()
                    + batch.indices.len() * size_of::<u32>();
                gpu_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    vertex_count: batch.vertices.len(),
                    index_count: batch.indices.len() as GLsizei,
                    texture,
                    alpha_mode: batch.alpha_mode,
                    double_sided: batch.double_sided,
                    unlit: batch.unlit,
                    aabb: batch.aabb,
                    max_draw_dist: batch.max_draw_dist,
                });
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
                let texture = match batch.texture_path.as_deref() {
                    Some(path) => {
                        self.get_or_upload_texture(path, vfs, tex_pack, max_tex, compact_tex)
                    }
                    None => self.white_tex,
                };
                let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
                self.mem_stats.geometry_vram_bytes += batch.vertices.len() * size_of::<Vertex>()
                    + batch.indices.len() * size_of::<u32>();
                gpu_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    vertex_count: batch.vertices.len(),
                    index_count: batch.indices.len() as GLsizei,
                    texture,
                    alpha_mode: batch.alpha_mode,
                    double_sided: batch.double_sided,
                    unlit: batch.unlit,
                    aabb: batch.aabb,
                    max_draw_dist: batch.max_draw_dist,
                });
            }
            if !gpu_batches.is_empty() {
                self.world_items.push(GpuWorldItem {
                    form_id: tb.form_id,
                    aabb: tb.aabb,
                    batches: gpu_batches,
                });
            }
        }

        if let Some(wp) = scene.water {
            self.water = Some(upload_water_plane(&self.gl, wp));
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
            unsafe {
                for b in &old.batches {
                    delete_gpu_batch(&self.gl, b);
                }
            }
        }
        let Some(path) = model_path else {
            return;
        };

        let mut vm_batches = Vec::new();
        let mut aabb = Aabb::EMPTY;

        if let Some(pm) = mesh_pack.and_then(|mp| mp.get(path)) {
            aabb = pm.aabb;
            for batch in &pm.batches {
                if batch.vertices.is_empty() || batch.indices.is_empty() {
                    continue;
                }
                let texture = match batch.texture_path.as_deref() {
                    Some(tp) => {
                        self.get_or_upload_texture(tp, vfs, tex_pack, max_tex, compact_tex)
                    }
                    None => self.white_tex,
                };
                let (vao, vbo, ebo) = upload_mesh(&self.gl, &batch.vertices, &batch.indices);
                vm_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    vertex_count: batch.vertices.len(),
                    index_count: batch.indices.len() as GLsizei,
                    texture,
                    alpha_mode: batch.alpha_mode,
                    double_sided: batch.double_sided,
                    unlit: batch.unlit,
                    aabb: batch.aabb,
                    max_draw_dist: 0.0,
                });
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
                let texture = match mesh.diffuse_texture.as_deref() {
                    Some(tp) => {
                        self.get_or_upload_texture(tp, vfs, tex_pack, max_tex, compact_tex)
                    }
                    None => self.white_tex,
                };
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
                let (vao, vbo, ebo) = upload_mesh(&self.gl, &verts, &mesh.indices);
                vm_batches.push(GpuBatch {
                    vao,
                    vbo,
                    ebo,
                    vertex_count: verts.len(),
                    index_count: mesh.indices.len() as GLsizei,
                    texture,
                    alpha_mode,
                    double_sided: mesh.double_sided,
                    unlit: mesh.unlit,
                    aabb: sub_aabb,
                    max_draw_dist: 0.0,
                });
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
        });
        self.recompute_texture_stats();
    }

    /// Update dynamic vertex buffers for an animated actor via VBO orphaning (`glBufferData`
    /// with `GL_STREAM_DRAW`), avoiding synchronous GPU pipeline stalls on Mali-G31 Panfrost.
    pub fn update_actor_vertices(&self, actor_idx: usize, batches: &[Vec<Vertex>]) {
        let Some(actor) = self.actors.get(actor_idx) else {
            return;
        };
        unsafe {
            for (gb, verts) in actor.batches.iter().zip(batches.iter()) {
                if verts.is_empty() || verts.len() != gb.vertex_count {
                    continue;
                }
                (self.gl.BindBuffer)(GL_ARRAY_BUFFER, gb.vbo);
                (self.gl.BufferData)(
                    GL_ARRAY_BUFFER,
                    (verts.len() * size_of::<Vertex>()) as GLsizeiptr,
                    verts.as_ptr() as *const c_void,
                    GL_STREAM_DRAW,
                );
            }
            (self.gl.BindBuffer)(GL_ARRAY_BUFFER, 0);
        }
    }

    /// Render a single crisp Fallout loading splash frame immediately before blocking on cell load.
    pub fn render_loading_screen(&mut self, width: i32, height: i32, message: &str) {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.ClearColor)(0.05, 0.04, 0.03, 1.0);
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        }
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
        self.hud.draw(&self.gl, w, h, &state);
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
        let (tex_id, tw, th, has_tex) = if !tex_path.is_empty() {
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

        unsafe {
            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.Disable)(GL_DEPTH_TEST);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Disable)(GL_CULL_FACE);
            (self.gl.Disable)(GL_BLEND);

            (self.gl.UseProgram)(self.backdrop_prog.program);
            (self.gl.ActiveTexture)(GL_TEXTURE0);
            (self.gl.BindTexture)(GL_TEXTURE_2D, tex_id);
            (self.gl.Uniform1i)(self.backdrop_prog.u_tex, 0);
            (self.gl.Uniform2f)(self.backdrop_prog.u_uv_scale, uv_scale[0], uv_scale[1]);
            (self.gl.Uniform2f)(self.backdrop_prog.u_uv_offset, uv_offset[0], uv_offset[1]);
            (self.gl.Uniform1f)(self.backdrop_prog.u_darken, darken_alpha.clamp(0.0, 0.92));
            (self.gl.Uniform1f)(self.backdrop_prog.u_vignette, 1.0);
            (self.gl.Uniform1f)(self.backdrop_prog.u_has_tex, if has_tex { 1.0 } else { 0.0 });

            (self.gl.BindVertexArray)(self.empty_vao);
            (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
            (self.gl.BindVertexArray)(0);
            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Enable)(GL_DEPTH_TEST);
        }
        has_tex
    }

    /// Render a full-screen Fallout artwork backdrop plus single-draw-call HUD directly to `fbo = 0`
    /// without requiring any 3D world geometry to be loaded (instant Main Title / Intro / Loading).
    pub fn render_backdrop_and_hud(
        &mut self,
        backdrop: Option<&BackdropSpec<'_>>,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        hud_state: &HudState,
        width: i32,
        height: i32,
    ) {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.ClearColor)(0.05, 0.035, 0.02, 1.0);
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        }
        if let Some(bd) = backdrop {
            self.draw_backdrop_texture(
                bd.tex_path,
                vfs,
                tex_pack,
                bd.pan_phase,
                bd.darken_alpha,
                w,
                h,
            );
        } else {
            self.draw_backdrop_texture("", vfs, tex_pack, 0.0, 0.25, w, h);
        }
        self.hud.draw(&self.gl, w, h, hud_state);
    }

    /// Render a decoded `.obvid` RGBA8888 video frame (aspect-preserving letterbox) + HUD directly
    /// to `fbo = 0`, reusing a single dynamic GL texture (zero per-frame GL allocations).
    pub fn render_rgba_frame_and_hud(
        &mut self,
        rgba: &[u8],
        img_w: u32,
        img_h: u32,
        hud_state: &HudState,
        width: i32,
        height: i32,
    ) {
        let w = width.max(1);
        let h = height.max(1);
        let expected = (img_w as usize) * (img_h as usize) * 4;
        if img_w == 0 || img_h == 0 || rgba.len() < expected {
            return;
        }
        unsafe {
            if self.video_tex == 0 {
                (self.gl.GenTextures)(1, &mut self.video_tex);
                (self.gl.BindTexture)(GL_TEXTURE_2D, self.video_tex);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as GLint);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as GLint);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE as GLint);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE as GLint);
            } else {
                (self.gl.BindTexture)(GL_TEXTURE_2D, self.video_tex);
            }
            if self.video_tex_size != (img_w, img_h) {
                (self.gl.TexImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as GLint,
                    img_w as GLsizei,
                    img_h as GLsizei,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr() as *const c_void,
                );
                self.video_tex_size = (img_w, img_h);
            } else {
                (self.gl.TexSubImage2D)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    img_w as GLsizei,
                    img_h as GLsizei,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_ptr() as *const c_void,
                );
            }

            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.ClearColor)(0.02, 0.015, 0.01, 1.0);
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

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

            (self.gl.Viewport)(vx, vy, vw, vh);
            (self.gl.Disable)(GL_DEPTH_TEST);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Disable)(GL_CULL_FACE);
            (self.gl.Disable)(GL_BLEND);

            (self.gl.UseProgram)(self.backdrop_prog.program);
            (self.gl.ActiveTexture)(GL_TEXTURE0);
            (self.gl.BindTexture)(GL_TEXTURE_2D, self.video_tex);
            (self.gl.Uniform1i)(self.backdrop_prog.u_tex, 0);
            (self.gl.Uniform2f)(self.backdrop_prog.u_uv_scale, 1.0, 1.0);
            (self.gl.Uniform2f)(self.backdrop_prog.u_uv_offset, 0.0, 0.0);
            (self.gl.Uniform1f)(self.backdrop_prog.u_darken, 0.04);
            (self.gl.Uniform1f)(self.backdrop_prog.u_vignette, 0.35);
            (self.gl.Uniform1f)(self.backdrop_prog.u_has_tex, 1.0);

            (self.gl.BindVertexArray)(self.empty_vao);
            (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
            (self.gl.BindVertexArray)(0);
            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Enable)(GL_DEPTH_TEST);
        }
        self.hud.draw(&self.gl, w, h, hud_state);
    }

    /// Render a full-screen Fallout artwork backdrop + HUD into an offscreen FBO and save to PPM.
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

        let mut fbo = 0;
        let mut color_rb = 0;
        let mut depth_rb = 0;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];

        unsafe {
            (self.gl.GenFramebuffers)(1, &mut fbo);
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);

            (self.gl.GenRenderbuffers)(1, &mut color_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, color_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_RGBA8, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_RENDERBUFFER,
                color_rb,
            );

            (self.gl.GenRenderbuffers)(1, &mut depth_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, depth_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_RENDERBUFFER,
                depth_rb,
            );

            let status = (self.gl.CheckFramebufferStatus)(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.DeleteRenderbuffers)(1, &depth_rb);
                (self.gl.DeleteRenderbuffers)(1, &color_rb);
                (self.gl.DeleteFramebuffers)(1, &fbo);
                return Err(format!("offscreen FBO incomplete: 0x{status:x}"));
            }

            (self.gl.Viewport)(0, 0, w, h);
            (self.gl.ClearColor)(0.05, 0.035, 0.02, 1.0);
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        }

        if let Some(bd) = backdrop {
            self.draw_backdrop_texture(
                bd.tex_path,
                vfs,
                tex_pack,
                bd.pan_phase,
                bd.darken_alpha,
                w,
                h,
            );
        } else {
            self.draw_backdrop_texture("", vfs, tex_pack, 0.0, 0.25, w, h);
        }
        self.hud.draw(&self.gl, w, h, hud_state);

        unsafe {
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (self.gl.PixelStorei)(GL_PACK_ALIGNMENT, 1);
            (self.gl.ReadPixels)(
                0,
                0,
                w,
                h,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr() as *mut c_void,
            );
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.DeleteRenderbuffers)(1, &depth_rb);
            (self.gl.DeleteRenderbuffers)(1, &color_rb);
            (self.gl.DeleteFramebuffers)(1, &fbo);
        }

        let mut f = File::create(out_path.as_ref())
            .map_err(|e| format!("failed to create PPM {}: {e}", out_path.as_ref().display()))?;
        write!(f, "P6\n{w} {h}\n255\n").map_err(|e| format!("PPM header write failed: {e}"))?;
        let mut row_rgb = vec![0u8; (w as usize) * 3];
        for y in (0..h as usize).rev() {
            let row_src = &pixels[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
            for x in 0..w as usize {
                row_rgb[x * 3] = row_src[x * 4];
                row_rgb[x * 3 + 1] = row_src[x * 4 + 1];
                row_rgb[x * 3 + 2] = row_src[x * 4 + 2];
            }
            f.write_all(&row_rgb)
                .map_err(|e| format!("PPM write failed: {e}"))?;
        }
        Ok(())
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
        let mut missing: Vec<String> = Vec::new();
        for p in needed {
            if let Some(entry) = self.textures.get_mut(p) {
                entry.last_used_gen = cur_gen;
            } else {
                missing.push(p.clone());
            }
        }
        if missing.is_empty() {
            return;
        }

        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2)
            .min(missing.len());

        let decode_one = |path: &str| -> Option<DecodedTexPayload> {
            decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex)
        };

        let decoded: Vec<(String, Option<DecodedTexPayload>)> = if workers <= 1 || missing.len() < 4
        {
            missing
                .iter()
                .map(|p| (p.clone(), decode_one(p)))
                .collect()
        } else {
            let chunk_size = missing.len().div_ceil(workers);
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                for chunk in missing.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        chunk
                            .iter()
                            .map(|p| (p.clone(), decode_one(p)))
                            .collect::<Vec<_>>()
                    }));
                }
                let mut merged = Vec::with_capacity(missing.len());
                for h in handles {
                    if let Ok(part) = h.join() {
                        merged.extend(part);
                    }
                }
                merged
            })
        };

        for (path, payload) in decoded {
            self.upload_decoded_texture(path, payload);
        }
    }

    fn upload_decoded_texture(&mut self, path: String, payload: Option<DecodedTexPayload>) -> GLuint {
        let cur_gen = self.cache_gen;
        let Some(data) = payload else {
            self.textures.insert(
                path,
                CachedTexture {
                    id: self.missing_tex,
                    width: 1,
                    height: 1,
                    bytes: 0,
                    etc2_bytes: 0,
                    last_used_gen: cur_gen,
                    kind: TexStorageKind::Missing,
                },
            );
            return self.missing_tex;
        };

        let mut tex_id = 0;
        let (tex_w, tex_h, vram_bytes, etc2_bytes, kind) = unsafe {
            (self.gl.GenTextures)(1, &mut tex_id);
            (self.gl.BindTexture)(GL_TEXTURE_2D, tex_id);
            (self.gl.PixelStorei)(GL_UNPACK_ALIGNMENT, 1);

            let res = match data {
                DecodedTexPayload::Rgb565 {
                    width,
                    height,
                    pixels,
                    vram_bytes,
                } => {
                    #[cfg(target_os = "macos")]
                    let internal_fmt = GL_RGB as GLint;
                    #[cfg(not(target_os = "macos"))]
                    let internal_fmt = GL_RGB565 as GLint;
                    (self.gl.TexImage2D)(
                        GL_TEXTURE_2D,
                        0,
                        internal_fmt,
                        width as GLsizei,
                        height as GLsizei,
                        0,
                        GL_RGB,
                        GL_UNSIGNED_SHORT_5_6_5,
                        pixels.as_ptr() as *const c_void,
                    );
                    (self.gl.GenerateMipmap)(GL_TEXTURE_2D);
                    (width, height, vram_bytes, 0, TexStorageKind::Rgb565)
                }
                DecodedTexPayload::Rgba8 {
                    width,
                    height,
                    pixels,
                    vram_bytes,
                } => {
                    (self.gl.TexImage2D)(
                        GL_TEXTURE_2D,
                        0,
                        GL_RGBA8 as GLint,
                        width as GLsizei,
                        height as GLsizei,
                        0,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        pixels.as_ptr() as *const c_void,
                    );
                    (self.gl.GenerateMipmap)(GL_TEXTURE_2D);
                    (width, height, vram_bytes, 0, TexStorageKind::Rgba8)
                }
                #[cfg(not(target_os = "macos"))]
                DecodedTexPayload::Etc2Compressed(enc) => {
                    let internal_fmt = match enc.format {
                        Etc2Format::Rgb8 => GL_COMPRESSED_RGB8_ETC2,
                        Etc2Format::Rgba8Eac => GL_COMPRESSED_RGBA8_ETC2_EAC,
                    };
                    for level in 0..enc.mip_count {
                        if let Some((mw, mh, slice)) = enc.mip_slice(level) {
                            (self.gl.CompressedTexImage2D)(
                                GL_TEXTURE_2D,
                                level as GLint,
                                internal_fmt,
                                mw as GLsizei,
                                mh as GLsizei,
                                0,
                                slice.len() as GLsizei,
                                slice.as_ptr() as *const c_void,
                            );
                        }
                    }
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
                    (self.gl.TexParameteri)(
                        GL_TEXTURE_2D,
                        GL_TEXTURE_MAX_LEVEL,
                        enc.mip_count.saturating_sub(1) as GLint,
                    );
                    let etc2_sz = enc.data.len();
                    let kind = match enc.format {
                        Etc2Format::Rgb8 => TexStorageKind::Etc2Rgb8,
                        Etc2Format::Rgba8Eac => TexStorageKind::Etc2Rgba8,
                    };
                    (enc.width, enc.height, etc2_sz, etc2_sz, kind)
                }
                #[cfg(target_os = "macos")]
                DecodedTexPayload::Etc2DecodedMips {
                    format,
                    etc2_bytes,
                    vram_bytes,
                    mips,
                } => {
                    let (bw, bh) = mips.first().map(|(w, h, _)| (*w, *h)).unwrap_or((1, 1));
                    for (level, (mw, mh, pixels)) in mips.iter().enumerate() {
                        (self.gl.TexImage2D)(
                            GL_TEXTURE_2D,
                            level as GLint,
                            GL_RGBA8 as GLint,
                            *mw as GLsizei,
                            *mh as GLsizei,
                            0,
                            GL_RGBA,
                            GL_UNSIGNED_BYTE,
                            pixels.as_ptr() as *const c_void,
                        );
                    }
                    (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
                    (self.gl.TexParameteri)(
                        GL_TEXTURE_2D,
                        GL_TEXTURE_MAX_LEVEL,
                        mips.len().saturating_sub(1) as GLint,
                    );
                    let kind = match format {
                        Etc2Format::Rgb8 => TexStorageKind::Etc2Rgb8,
                        Etc2Format::Rgba8Eac => TexStorageKind::Etc2Rgba8,
                    };
                    (bw, bh, vram_bytes, etc2_bytes, kind)
                }
            };

            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
            res
        };

        self.textures.insert(
            path,
            CachedTexture {
                id: tex_id,
                width: tex_w,
                height: tex_h,
                bytes: vram_bytes,
                etc2_bytes,
                last_used_gen: cur_gen,
                kind,
            },
        );
        tex_id
    }

    fn get_or_upload_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
        max_tex: u32,
        compact_tex: bool,
    ) -> GLuint {
        let cur_gen = self.cache_gen;
        if let Some(entry) = self.textures.get_mut(path) {
            entry.last_used_gen = cur_gen;
            return entry.id;
        }

        let payload = decode_texture_payload(path, vfs, tex_pack, max_tex, compact_tex);
        self.upload_decoded_texture(path.to_string(), payload)
    }

    fn get_or_upload_backdrop_texture(
        &mut self,
        path: &str,
        vfs: &Vfs,
        tex_pack: Option<&TexturePack>,
    ) -> GLuint {
        let cur_gen = self.cache_gen;
        if let Some(entry) = self.textures.get_mut(path) {
            entry.last_used_gen = cur_gen;
            return entry.id;
        }

        // Decode backdrops up to 1024px so full-screen Fallout artwork stays razor sharp.
        let payload = decode_texture_payload(path, vfs, tex_pack, 1024, false);
        let id = self.upload_decoded_texture(path.to_string(), payload);
        if id != self.missing_tex {
            unsafe {
                (self.gl.BindTexture)(GL_TEXTURE_2D, id);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
        }
        self.recompute_texture_stats();
        id
    }

    /// Current live GPU VRAM texture cache footprint (bytes).
    pub fn texture_cache_bytes(&self) -> usize {
        self.textures.values().map(|t| t.bytes).sum()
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
        let mut total_bytes: usize = self.textures.values().map(|t| t.bytes).sum();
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
                    unsafe {
                        (self.gl.DeleteTextures)(1, &removed.id);
                    }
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
        for t in self.textures.values() {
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

    fn ensure_scale_target(&mut self, w: i32, h: i32) -> Option<GLuint> {
        if let Some(st) = &self.scale_target {
            if st.width == w && st.height == h {
                return Some(st.fbo);
            }
        }
        self.destroy_scale_target();

        let mut fbo = 0;
        let mut color_tex = 0;
        let mut depth_rb = 0;
        unsafe {
            (self.gl.GenFramebuffers)(1, &mut fbo);
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);

            (self.gl.GenTextures)(1, &mut color_tex);
            (self.gl.BindTexture)(GL_TEXTURE_2D, color_tex);
            (self.gl.TexImage2D)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (self.gl.FramebufferTexture2D)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                color_tex,
                0,
            );

            (self.gl.GenRenderbuffers)(1, &mut depth_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, depth_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_RENDERBUFFER,
                depth_rb,
            );

            let ok = (self.gl.CheckFramebufferStatus)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            if !ok {
                (self.gl.DeleteRenderbuffers)(1, &depth_rb);
                (self.gl.DeleteTextures)(1, &color_tex);
                (self.gl.DeleteFramebuffers)(1, &fbo);
                return None;
            }
        }
        self.scale_target = Some(ScaleTarget {
            fbo,
            color_tex,
            depth_rb,
            width: w,
            height: h,
        });
        Some(fbo)
    }

    fn destroy_scale_target(&mut self) {
        if let Some(st) = self.scale_target.take() {
            unsafe {
                (self.gl.DeleteRenderbuffers)(1, &st.depth_rb);
                (self.gl.DeleteTextures)(1, &st.color_tex);
                (self.gl.DeleteFramebuffers)(1, &st.fbo);
            }
        }
    }

    pub fn render(
        &mut self,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
    ) -> FrameStats {
        self.render_into_fbo(0, camera, width, height, params)
    }

    fn render_into_fbo(
        &mut self,
        dest_fbo: GLuint,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
    ) -> FrameStats {
        let out_w = width.max(1);
        let out_h = height.max(1);
        let scale = params.render_scale.clamp(0.5, 1.0);
        let use_scaled_fbo = scale < 0.995;

        let (world_fbo, world_w, world_h) = if use_scaled_fbo {
            let sw = ((out_w as f32 * scale).round() as i32).max(64);
            let sh = ((out_h as f32 * scale).round() as i32).max(64);
            if let Some(sfbo) = self.ensure_scale_target(sw, sh) {
                (sfbo, sw, sh)
            } else {
                (dest_fbo, out_w, out_h)
            }
        } else {
            (dest_fbo, out_w, out_h)
        };

        let mut stats = self.render_world_pass(world_fbo, camera, world_w, world_h, params);

        unsafe {
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, dest_fbo);
            (self.gl.Viewport)(0, 0, out_w, out_h);

            // If 3D world rendered into an internal scaled FBO, blit it cleanly with bilinear upscaling.
            if world_fbo != dest_fbo {
                if let Some(st) = &self.scale_target {
                    (self.gl.Disable)(GL_DEPTH_TEST);
                    (self.gl.DepthMask)(GL_FALSE);
                    (self.gl.Disable)(GL_CULL_FACE);
                    (self.gl.Disable)(GL_BLEND);
                    (self.gl.UseProgram)(self.blit_prog.program);
                    (self.gl.ActiveTexture)(GL_TEXTURE0);
                    (self.gl.BindTexture)(GL_TEXTURE_2D, st.color_tex);
                    (self.gl.Uniform1i)(self.blit_prog.u_tex, 0);
                    (self.gl.BindVertexArray)(self.empty_vao);
                    (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
                    (self.gl.DepthMask)(GL_TRUE);
                    (self.gl.Enable)(GL_DEPTH_TEST);
                }
            }

            // Crisp native-resolution 2D HUD & RPG overlays
            if let Some(hud_state) = params.hud {
                self.hud.draw(&self.gl, out_w, out_h, hud_state);
                stats.draw_calls += 1;
            }
        }

        stats
    }

    fn render_world_pass(
        &self,
        target_fbo: GLuint,
        camera: &Camera,
        width: i32,
        height: i32,
        params: &RenderParams<'_>,
    ) -> FrameStats {
        let time_sec = params.time_sec;
        let hour = params.hour;
        let dist_scale = params.draw_dist_scale;
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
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
                    // Match the 2-pass World LOD horizon fog range so the 3×3 foreground blends
                    // seamlessly into distant Mojave mountains with zero abrupt fog-wall cutoff.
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

        let mut light_rel_rad = [0.0f32; MAX_POINT_LIGHTS * 4];
        let mut light_col_int = [0.0f32; MAX_POINT_LIGHTS * 4];
        let mut active_lights = self.select_active_lights(
            camera.pos,
            time_sec,
            &mut light_rel_rad,
            &mut light_col_int,
        );
        // Inject transient warm muzzle-flash & active Dynamite explosion dynamic point lights!
        if params.viewmodel.muzzle_flash > 0.02 {
            let slot = if active_lights < MAX_POINT_LIGHTS {
                let s = active_lights;
                active_lights += 1;
                s
            } else {
                MAX_POINT_LIGHTS - 1
            };
            let rel = camera.forward().scale(36.0).add(camera.right().scale(8.0));
            light_rel_rad[slot * 4] = rel.x;
            light_rel_rad[slot * 4 + 1] = rel.y;
            light_rel_rad[slot * 4 + 2] = rel.z;
            light_rel_rad[slot * 4 + 3] = 420.0;
            light_col_int[slot * 4] = 1.0;
            light_col_int[slot * 4 + 1] = 0.72;
            light_col_int[slot * 4 + 2] = 0.30;
            light_col_int[slot * 4 + 3] = 2.6 * params.viewmodel.muzzle_flash.clamp(0.0, 1.0);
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
                light_rel_rad[slot * 4] = rel.x;
                light_rel_rad[slot * 4 + 1] = rel.y;
                light_rel_rad[slot * 4 + 2] = rel.z;
                light_rel_rad[slot * 4 + 3] = (exp.radius * 2.6).max(650.0);
                light_col_int[slot * 4] = 1.0;
                light_col_int[slot * 4 + 1] = 0.56;
                light_col_int[slot * 4 + 2] = 0.14;
                light_col_int[slot * 4 + 3] = 3.8 * exp.alpha.clamp(0.0, 1.0);
            }
        }

        let mut stats = FrameStats {
            active_point_lights: active_lights,
            ..Default::default()
        };

        // Precompute visible actor model matrices using live AI poses (skipping Inactive scripted actors).
        let visible_actors: Vec<(&GpuActorGroup, Mat4, Aabb)> = self
            .actors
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
                    Some((a, model, aabb))
                } else {
                    None
                }
            })
            .collect();

        // Filter visible un-looted loose world items (distance + frustum culled).
        let visible_items: Vec<&GpuWorldItem> = self
            .world_items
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

        unsafe {
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, target_fbo);
            (self.gl.Viewport)(0, 0, width.max(1), height.max(1));
            (self.gl.DepthMask)(GL_TRUE);
            if self.lighting.is_interior {
                (self.gl.ClearColor)(fog_color[0], fog_color[1], fog_color[2], 1.0);
            } else {
                (self.gl.ClearColor)(env.sky_top[0], env.sky_top[1], env.sky_top[2], 1.0);
            }
            (self.gl.Clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);

            // Sky pass + Real 2-pass World LOD (or procedural Mojave horizon skyline fallback).
            if !self.lighting.is_interior {
                self.draw_sky(camera, aspect, &env);
                if self.has_world_lod() {
                    self.draw_world_lod(camera, aspect, &env, fog_color, &mut stats);
                } else {
                    self.draw_mojave_skyline(camera, aspect, params.hour, &env, &mut stats);
                }
            }

            // Bind opaque shader (ZERO `discard` -> keeps Mali-G31 hardware Early-Z active!)
            self.bind_world_uniforms(
                &self.world_opaque,
                &vp,
                camera.pos,
                sun_dir,
                sun_color,
                ambient_color,
                sky_color,
                ground_color,
                fog_color,
                fog_near,
                fog_far,
                active_lights,
                &light_rel_rad,
                &light_col_int,
            );

            (self.gl.ActiveTexture)(GL_TEXTURE0);
            (self.gl.Enable)(GL_DEPTH_TEST);

            // Pass 1: Opaque world + loose items + opaque actors
            (self.gl.Disable)(GL_BLEND);
            (self.gl.Disable)(GL_POLYGON_OFFSET_FILL);
            (self.gl.DepthFunc)(GL_LESS);
            (self.gl.DepthMask)(GL_TRUE);
            for b in &self.batches {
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
                self.draw_batch(&self.world_opaque, b, &mut stats);
            }
            for item in &visible_items {
                for b in &item.batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        self.draw_batch(&self.world_opaque, b, &mut stats);
                    }
                }
            }
            for (actor, model, _) in &visible_actors {
                (self.gl.UniformMatrix4fv)(self.world_opaque.u_model, 1, GL_FALSE, model.c.as_ptr());
                for b in &actor.batches {
                    if matches!(b.alpha_mode, AlphaMode::Opaque) {
                        self.draw_batch(&self.world_opaque, b, &mut stats);
                    }
                }
            }

            // Switch to alpha-test/blend shader for Pass 2 (terrain splats), Pass 3 (cutouts), Pass 5 (blended).
            self.bind_world_uniforms(
                &self.world_alpha,
                &vp,
                camera.pos,
                sun_dir,
                sun_color,
                ambient_color,
                sky_color,
                ground_color,
                fog_color,
                fog_near,
                fog_far,
                active_lights,
                &light_rel_rad,
                &light_col_int,
            );

            // Pass 2: Terrain alpha splats
            (self.gl.Enable)(GL_BLEND);
            (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.gl.DepthFunc)(GL_LEQUAL);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Enable)(GL_POLYGON_OFFSET_FILL);
            (self.gl.PolygonOffset)(-1.0, -1.0);
            (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, 0.004);
            for b in &self.batches {
                if !matches!(b.alpha_mode, AlphaMode::TerrainSplat) {
                    continue;
                }
                if !frustum.intersects_aabb(&b.aabb) {
                    stats.culled_batches += 1;
                    continue;
                }
                self.draw_batch(&self.world_alpha, b, &mut stats);
            }
            (self.gl.Disable)(GL_POLYGON_OFFSET_FILL);

            // Pass 3: Alpha-tested cutouts (foliage, fences, grates, items, actor hair/beards)
            (self.gl.Disable)(GL_BLEND);
            (self.gl.DepthFunc)(GL_LESS);
            (self.gl.DepthMask)(GL_TRUE);
            for b in &self.batches {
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
                (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, thresh as f32 / 255.0);
                self.draw_batch(&self.world_alpha, b, &mut stats);
            }
            for item in &visible_items {
                for b in &item.batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, thresh as f32 / 255.0);
                    self.draw_batch(&self.world_alpha, b, &mut stats);
                }
            }
            for (actor, model, _) in &visible_actors {
                (self.gl.UniformMatrix4fv)(self.world_alpha.u_model, 1, GL_FALSE, model.c.as_ptr());
                for b in &actor.batches {
                    let AlphaMode::AlphaTest(thresh) = b.alpha_mode else {
                        continue;
                    };
                    (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, thresh as f32 / 255.0);
                    self.draw_batch(&self.world_alpha, b, &mut stats);
                }
            }
            (self.gl.UniformMatrix4fv)(
                self.world_alpha.u_model,
                1,
                GL_FALSE,
                Mat4::IDENTITY.c.as_ptr(),
            );

            // Pass 4: Water surface (if cell has valid XCLW water plane)
            if let Some(water) = &self.water {
                self.draw_water(
                    water,
                    &vp,
                    camera.pos,
                    time_sec,
                    sun_dir,
                    sun_color,
                    sky_color,
                    fog_color,
                    &mut stats,
                );
                (self.gl.UseProgram)(self.world_alpha.program);
            }

            // Pass 5: Alpha-blended & additive transparent geometry (sorted back-to-front)
            let mut blended: Vec<(f32, &GpuBatch, Option<Mat4>)> = Vec::new();
            for b in &self.batches {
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
                blended.push((d2, b, None));
            }
            for item in &visible_items {
                let d2 = item.aabb.center().sub(camera.pos).length_sq();
                for b in &item.batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, b, None));
                    }
                }
            }
            for (actor, model, aabb) in &visible_actors {
                let d2 = aabb.center().sub(camera.pos).length_sq();
                for b in &actor.batches {
                    if matches!(b.alpha_mode, AlphaMode::AlphaBlend | AlphaMode::Additive) {
                        blended.push((d2, b, Some(*model)));
                    }
                }
            }
            blended.sort_by(|a, b| b.0.total_cmp(&a.0));

            (self.gl.Enable)(GL_BLEND);
            (self.gl.DepthMask)(GL_FALSE);
            (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, 0.01);
            for (_, b, model_opt) in blended {
                if matches!(b.alpha_mode, AlphaMode::Additive) {
                    (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE);
                } else {
                    (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                }
                let m = model_opt.unwrap_or(Mat4::IDENTITY);
                (self.gl.UniformMatrix4fv)(self.world_alpha.u_model, 1, GL_FALSE, m.c.as_ptr());
                self.draw_batch(&self.world_alpha, b, &mut stats);
            }

            // Pass 5b: Single-draw-call additive 3D World VFX (gunfire tracers, muzzle flashes, thrown dynamite & 3D explosion fireballs)
            if let Some(vfx) = params.vfx {
                self.draw_world_vfx(camera, vfx, &mut stats);
            }

            // Pass 6: First-Person Weapon Viewmodel (cleared depth buffer, tight near plane; hidden behind modal UI)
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
                        | UiOverlay::Loading(_)
                )
            );
            if !modal_open {
                if let Some(vm) = &self.viewmodel {
                    self.draw_viewmodel(vm, camera, aspect, params.viewmodel, &mut stats);
                }
            }

            (self.gl.DepthMask)(GL_TRUE);
            (self.gl.Disable)(GL_BLEND);
            (self.gl.BindVertexArray)(0);
        }

        stats
    }

    unsafe fn draw_world_vfx(
        &self,
        camera: &Camera,
        vfx: &WorldVfxFrame,
        stats: &mut FrameStats,
    ) {
        if vfx.tracers.is_empty()
            && vfx.dynamites.is_empty()
            && vfx.explosions.is_empty()
            && vfx.impacts.is_empty()
        {
            return;
        }
        let verts = build_world_vfx_vertices(camera.pos, camera.right(), camera.up(), vfx);
        if verts.is_empty() {
            return;
        }

        (self.gl.UseProgram)(self.world_alpha.program);
        (self.gl.UniformMatrix4fv)(
            self.world_alpha.u_model,
            1,
            GL_FALSE,
            Mat4::IDENTITY.c.as_ptr(),
        );
        (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, 0.0);
        (self.gl.Uniform1f)(self.world_alpha.u_unlit, 1.0);
        (self.gl.Disable)(GL_CULL_FACE);
        (self.gl.Enable)(GL_BLEND);
        (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.BindTexture)(GL_TEXTURE_2D, self.white_tex);

        (self.gl.BindVertexArray)(self.vfx_vao);
        (self.gl.BindBuffer)(GL_ARRAY_BUFFER, self.vfx_vbo);
        (self.gl.BufferData)(
            GL_ARRAY_BUFFER,
            (verts.len() * size_of::<Vertex>()) as GLsizeiptr,
            verts.as_ptr() as *const c_void,
            GL_DYNAMIC_DRAW,
        );
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, verts.len() as GLsizei);
        (self.gl.BindVertexArray)(0);

        stats.draw_calls += 1;
        stats.triangles += verts.len() / 3;
    }

    unsafe fn draw_viewmodel(
        &self,
        vm: &GpuViewmodel,
        camera: &Camera,
        aspect: f32,
        anim: ViewmodelAnim,
        stats: &mut FrameStats,
    ) {
        // CRITICAL: DepthMask MUST be GL_TRUE before glClear(GL_DEPTH_BUFFER_BIT) — otherwise OpenGL masks out the clear!
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Enable)(GL_DEPTH_TEST);
        (self.gl.DepthFunc)(GL_LESS);
        (self.gl.Disable)(GL_BLEND);
        (self.gl.Clear)(GL_DEPTH_BUFFER_BIT);

        // Tight near-plane viewmodel projection so weapon never clips into near plane or walls
        let vm_proj = Mat4::perspective(54.0_f32.to_radians(), aspect, 0.5, 250.0);
        let vm_vp = vm_proj.mul(&camera.view_matrix());

        let fwd = camera.forward();
        let right = camera.right();
        let up = camera.up();

        // Hip vs ADS offset in camera space (right, forward, up)
        let aim = anim.aim_blend.clamp(0.0, 1.0);
        let bob_x = (anim.bob_phase).cos() * 0.42 * anim.bob_amount * (1.0 - aim * 0.7);
        let bob_z = (anim.bob_phase * 2.0).sin().abs() * 0.42 * anim.bob_amount * (1.0 - aim * 0.7);
        let recoil = anim.recoil.clamp(0.0, 1.0);
        let reload = anim.reload_dip.clamp(0.0, 1.0);

        let off_right = 5.8 * (1.0 - aim * 0.88) + bob_x;
        let off_fwd = 17.5 - aim * 2.5 - recoil * 2.8;
        let off_up = -4.0 * (1.0 - aim * 0.48) - bob_z - reload * 7.5 + recoil * 0.6;

        let anchor = camera
            .pos
            .add(right.scale(off_right))
            .add(fwd.scale(off_fwd))
            .add(up.scale(off_up));

        // Camera basis matrix: columns are (right, fwd, up) so weapon +X=right, +Y=forward, +Z=up
        let cam_basis = Mat3::from_rows([
            right.x, fwd.x, up.x, //
            right.y, fwd.y, up.y, //
            right.z, fwd.z, up.z,
        ]);
        // Subtle inward yaw toward crosshair + slight nose-up + recoil kick + reload tilt
        let yaw_in = (7.5_f32 * (1.0 - aim)).to_radians();
        let pitch_kick = (1.5 * (1.0 - aim) + recoil * 13.0 - reload * 28.0).to_radians();
        let roll_tilt = (reload * 18.0).to_radians();
        let local_anim_rot = Mat3::from_axis_angle(Vec3::Z, yaw_in)
            .mul_mat3(&Mat3::from_axis_angle(Vec3::X, pitch_kick))
            .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, roll_tilt));

        let rot = cam_basis.mul_mat3(&local_anim_rot).mul_mat3(&vm.align_rot);
        let center_offset = rot.mul_vec3(vm.local_center).scale(vm.norm_scale);
        let model = Mat4::from_transform(&Transform {
            translation: anchor.sub(center_offset),
            rotation: rot,
            scale: vm.norm_scale,
        });

        (self.gl.UseProgram)(self.world_alpha.program);
        (self.gl.UniformMatrix4fv)(self.world_alpha.u_view_proj, 1, GL_FALSE, vm_vp.c.as_ptr());
        (self.gl.UniformMatrix4fv)(self.world_alpha.u_model, 1, GL_FALSE, model.c.as_ptr());
        (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, 0.0);

        for b in &vm.batches {
            if matches!(b.alpha_mode, AlphaMode::AlphaTest(t) if t > 0) {
                if let AlphaMode::AlphaTest(thresh) = b.alpha_mode {
                    (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, thresh as f32 / 255.0);
                }
            } else {
                (self.gl.Uniform1f)(self.world_alpha.u_alpha_ref, 0.0);
            }
            self.draw_batch(&self.world_alpha, b, stats);
        }
    }

    fn select_active_lights(
        &self,
        cam_pos: Vec3,
        time_sec: f32,
        out_rel_rad: &mut [f32; MAX_POINT_LIGHTS * 4],
        out_col_int: &mut [f32; MAX_POINT_LIGHTS * 4],
    ) -> usize {
        if self.point_lights.is_empty() {
            return 0;
        }
        let mut ranked: Vec<(f32, &PointLight)> = self
            .point_lights
            .iter()
            .map(|l| {
                let d = l.pos.sub(cam_pos).length();
                // Rank by normalized distance so bright close lights win cleanly.
                let score = d / l.radius.max(64.0) + d * 0.0005;
                (score, l)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

        let count = ranked.len().min(MAX_POINT_LIGHTS);
        for (i, (_, l)) in ranked.into_iter().take(count).enumerate() {
            let rel = l.pos.sub(cam_pos);
            let mut intensity = l.intensity;
            if l.flicker {
                let wave = (time_sec * 7.3 + l.phase).sin() * 0.6
                    + (time_sec * 13.7 + l.phase * 1.9).cos() * 0.4;
                intensity *= 0.88 + 0.12 * wave;
            }
            out_rel_rad[i * 4] = rel.x;
            out_rel_rad[i * 4 + 1] = rel.y;
            out_rel_rad[i * 4 + 2] = rel.z;
            out_rel_rad[i * 4 + 3] = l.radius;

            out_col_int[i * 4] = l.color[0];
            out_col_int[i * 4 + 1] = l.color[1];
            out_col_int[i * 4 + 2] = l.color[2];
            out_col_int[i * 4 + 3] = intensity;
        }
        count
    }

    unsafe fn draw_sky(&self, camera: &Camera, aspect: f32, env: &MojaveEnvironment) {
        let fwd = camera.forward();
        let right = camera.right();
        let up = camera.up();
        let tan_half = (0.5 * camera.fov_y_deg.to_radians()).tan();

        (self.gl.Disable)(GL_DEPTH_TEST);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.Disable)(GL_CULL_FACE);
        (self.gl.Enable)(GL_BLEND);
        (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

        (self.gl.UseProgram)(self.sky_prog.program);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_forward, fwd.x, fwd.y, fwd.z);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_right, right.x, right.y, right.z);
        (self.gl.Uniform3f)(self.sky_prog.u_cam_up, up.x, up.y, up.z);
        (self.gl.Uniform2f)(self.sky_prog.u_proj_scale, tan_half * aspect, tan_half);
        (self.gl.Uniform3f)(
            self.sky_prog.u_sun_dir,
            env.sun_dir.x,
            env.sun_dir.y,
            env.sun_dir.z,
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sun_color,
            env.sun_color[0],
            env.sun_color[1],
            env.sun_color[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_moon_dir,
            env.moon_dir.x,
            env.moon_dir.y,
            env.moon_dir.z,
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_top,
            env.sky_top[0],
            env.sky_top[1],
            env.sky_top[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_mid,
            env.sky_mid[0],
            env.sky_mid[1],
            env.sky_mid[2],
        );
        (self.gl.Uniform3f)(
            self.sky_prog.u_sky_horizon,
            env.sky_horizon[0],
            env.sky_horizon[1],
            env.sky_horizon[2],
        );
        (self.gl.Uniform1f)(self.sky_prog.u_night_factor, env.night_factor);

        (self.gl.BindVertexArray)(self.empty_vao);
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, 3);
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Enable)(GL_DEPTH_TEST);
    }

    unsafe fn draw_mojave_skyline(
        &self,
        camera: &Camera,
        aspect: f32,
        hour: f32,
        env: &MojaveEnvironment,
        stats: &mut FrameStats,
    ) {
        let bearing = compute_lucky38_bearing_deg(camera.pos.x, camera.pos.y);
        let hour_norm = hour.rem_euclid(24.0);
        let (mut index_count, cached_hour, cached_bearing) = self.skyline_cache.get();
        let needs_rebuild = index_count == 0
            || (hour_norm - cached_hour).abs() > 0.03
            || (bearing - cached_bearing).abs() > 0.5;
        if needs_rebuild {
            let (verts, indices) = build_mojave_skyline_mesh(env, bearing);
            index_count = indices.len() as GLsizei;
            self.skyline_cache.set((index_count, hour_norm, bearing));
            (self.gl.BindVertexArray)(self.skyline_vao);
            (self.gl.BindBuffer)(GL_ARRAY_BUFFER, self.skyline_vbo);
            (self.gl.BufferData)(
                GL_ARRAY_BUFFER,
                (verts.len() * size_of::<Vertex>()) as GLsizeiptr,
                verts.as_ptr() as *const c_void,
                GL_STATIC_DRAW,
            );
            (self.gl.BindBuffer)(GL_ELEMENT_ARRAY_BUFFER, self.skyline_ebo);
            (self.gl.BufferData)(
                GL_ELEMENT_ARRAY_BUFFER,
                (indices.len() * size_of::<u32>()) as GLsizeiptr,
                indices.as_ptr() as *const c_void,
                GL_STATIC_DRAW,
            );
            (self.gl.BindVertexArray)(0);
        }
        if index_count <= 0 {
            return;
        }

        let sky_view = Mat4::look_at(Vec3::ZERO, camera.forward(), Vec3::Z);
        let sky_proj = Mat4::perspective(camera.fov_y_deg.to_radians(), aspect, 50.0, 25000.0);
        let sky_vp = sky_proj.mul(&sky_view);

        (self.gl.Disable)(GL_DEPTH_TEST);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.Disable)(GL_CULL_FACE);
        (self.gl.Enable)(GL_BLEND);
        (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

        (self.gl.UseProgram)(self.world_opaque.program);
        (self.gl.UniformMatrix4fv)(self.world_opaque.u_view_proj, 1, GL_FALSE, sky_vp.c.as_ptr());
        (self.gl.UniformMatrix4fv)(
            self.world_opaque.u_model,
            1,
            GL_FALSE,
            Mat4::IDENTITY.c.as_ptr(),
        );
        (self.gl.Uniform3f)(self.world_opaque.u_cam_pos, 0.0, 0.0, 0.0);
        (self.gl.Uniform2f)(self.world_opaque.u_fog_range, 1.0e9, 2.0e9);
        (self.gl.Uniform1f)(self.world_opaque.u_unlit, 1.0);
        (self.gl.Uniform1i)(self.world_opaque.u_tex, 0);
        (self.gl.ActiveTexture)(GL_TEXTURE0);
        (self.gl.BindTexture)(GL_TEXTURE_2D, self.white_tex);

        (self.gl.BindVertexArray)(self.skyline_vao);
        (self.gl.DrawElements)(
            GL_TRIANGLES,
            index_count,
            GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        (self.gl.BindVertexArray)(0);

        (self.gl.Disable)(GL_BLEND);
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Enable)(GL_DEPTH_TEST);
        stats.draw_calls += 1;
        stats.triangles += (index_count as usize) / 3;
    }

    /// 2-pass distant World LOD rendering using the untouched opaque world shader (`shader.rs`).
    /// Uses `[near=2000, far=450000]` for full 24-bit depth precision across the Mojave, then clears
    /// `GL_DEPTH_BUFFER_BIT` so the active `3×3` near world draws cleanly on top with zero z-fighting.
    unsafe fn draw_world_lod(
        &self,
        camera: &Camera,
        aspect: f32,
        env: &MojaveEnvironment,
        fog_color: [f32; 3],
        stats: &mut FrameStats,
    ) {
        if self.lod_tiles.is_empty() {
            return;
        }
        let lod_view = camera.view_matrix();
        let lod_proj = Mat4::perspective(
            camera.fov_y_deg.to_radians(),
            aspect,
            2_000.0,
            450_000.0,
        );
        let lod_vp = lod_proj.mul(&lod_view);
        let lod_frustum = Frustum::from_view_proj(&lod_vp);
        let zero_rel = [0.0f32; MAX_POINT_LIGHTS * 4];
        let zero_col = [0.0f32; MAX_POINT_LIGHTS * 4];

        // Blend LOD horizon fog softly toward `env.sky_horizon` so far ridges dissolve into sky.
        let lod_fog = [
            fog_color[0] * 0.65 + env.sky_horizon[0] * 0.35,
            fog_color[1] * 0.65 + env.sky_horizon[1] * 0.35,
            fog_color[2] * 0.65 + env.sky_horizon[2] * 0.35,
        ];

        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Clear)(GL_DEPTH_BUFFER_BIT);
        (self.gl.Enable)(GL_DEPTH_TEST);
        (self.gl.DepthFunc)(GL_LESS);
        (self.gl.Disable)(GL_BLEND);
        (self.gl.Disable)(GL_CULL_FACE);

        self.bind_world_uniforms(
            &self.world_opaque,
            &lod_vp,
            camera.pos,
            env.light_dir,
            env.sun_color,
            env.ambient_color,
            env.sky_mid,
            env.ground_color,
            lod_fog,
            14_000.0,
            260_000.0,
            0,
            &zero_rel,
            &zero_col,
        );
        (self.gl.Uniform1f)(self.world_opaque.u_unlit, 0.0);
        (self.gl.ActiveTexture)(GL_TEXTURE0);

        let mut drawn = 0usize;
        for key in &self.lod_order {
            if drawn >= LOD_MAX_ACTIVE_TILES {
                break;
            }
            let Some(tile) = self.lod_tiles.get(key) else {
                continue;
            };
            if tile.index_count <= 0 || !lod_frustum.intersects_aabb(&tile.aabb) {
                continue;
            }
            let tex_id = tile
                .tex_key
                .as_ref()
                .and_then(|k| self.lod_textures.get(k))
                .map(|t| t.id)
                .unwrap_or(self.missing_tex);
            let _ = tile.is_terrain;
            (self.gl.UniformMatrix4fv)(
                self.world_opaque.u_model,
                1,
                GL_FALSE,
                tile.model.c.as_ptr(),
            );
            (self.gl.BindTexture)(GL_TEXTURE_2D, tex_id);
            (self.gl.BindVertexArray)(tile.vao);
            (self.gl.DrawElements)(
                GL_TRIANGLES,
                tile.index_count,
                GL_UNSIGNED_INT,
                std::ptr::null(),
            );
            drawn += 1;
            stats.draw_calls += 1;
            stats.triangles += tile.triangle_count;
        }
        (self.gl.BindVertexArray)(0);

        // Clear depth buffer before rendering the near [6..28000] active 3×3 world pass.
        (self.gl.DepthMask)(GL_TRUE);
        (self.gl.Clear)(GL_DEPTH_BUFFER_BIT);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_water(
        &self,
        water: &GpuWater,
        vp: &Mat4,
        cam_pos: Vec3,
        time_sec: f32,
        sun_dir: Vec3,
        sun_color: [f32; 3],
        sky_color: [f32; 3],
        fog_color: [f32; 3],
        stats: &mut FrameStats,
    ) {
        (self.gl.Enable)(GL_BLEND);
        (self.gl.BlendFunc)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        (self.gl.DepthMask)(GL_FALSE);
        (self.gl.Disable)(GL_CULL_FACE);

        (self.gl.UseProgram)(self.water_prog.program);
        (self.gl.UniformMatrix4fv)(self.water_prog.u_view_proj, 1, GL_FALSE, vp.c.as_ptr());
        (self.gl.Uniform3f)(self.water_prog.u_cam_pos, cam_pos.x, cam_pos.y, cam_pos.z);
        (self.gl.Uniform1f)(self.water_prog.u_time, time_sec);
        (self.gl.Uniform3f)(self.water_prog.u_sun_dir, sun_dir.x, sun_dir.y, sun_dir.z);
        (self.gl.Uniform3f)(
            self.water_prog.u_sun_color,
            sun_color[0],
            sun_color[1],
            sun_color[2],
        );
        (self.gl.Uniform3f)(
            self.water_prog.u_sky_color,
            sky_color[0],
            sky_color[1],
            sky_color[2],
        );
        (self.gl.Uniform3f)(
            self.water_prog.u_fog_color,
            fog_color[0],
            fog_color[1],
            fog_color[2],
        );
        (self.gl.Uniform2f)(
            self.water_prog.u_fog_range,
            self.lighting.fog_near,
            self.lighting.fog_far,
        );

        (self.gl.BindVertexArray)(water.vao);
        (self.gl.DrawArrays)(GL_TRIANGLES, 0, water.vertex_count);
        stats.draw_calls += 1;
        stats.triangles += (water.vertex_count as usize) / 3;
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn bind_world_uniforms(
        &self,
        prog: &WorldProgram,
        vp: &Mat4,
        cam_pos: Vec3,
        sun_dir: Vec3,
        sun_color: [f32; 3],
        ambient_color: [f32; 3],
        sky_color: [f32; 3],
        ground_color: [f32; 3],
        fog_color: [f32; 3],
        fog_near: f32,
        fog_far: f32,
        active_lights: usize,
        light_rel_rad: &[f32; MAX_POINT_LIGHTS * 4],
        light_col_int: &[f32; MAX_POINT_LIGHTS * 4],
    ) {
        (self.gl.UseProgram)(prog.program);
        (self.gl.UniformMatrix4fv)(prog.u_view_proj, 1, GL_FALSE, vp.c.as_ptr());
        (self.gl.UniformMatrix4fv)(prog.u_model, 1, GL_FALSE, Mat4::IDENTITY.c.as_ptr());
        (self.gl.Uniform3f)(prog.u_cam_pos, cam_pos.x, cam_pos.y, cam_pos.z);
        (self.gl.Uniform1i)(prog.u_tex, 0);
        (self.gl.Uniform3f)(prog.u_sun_dir, sun_dir.x, sun_dir.y, sun_dir.z);
        (self.gl.Uniform3f)(prog.u_sun_color, sun_color[0], sun_color[1], sun_color[2]);
        (self.gl.Uniform3f)(
            prog.u_ambient_color,
            ambient_color[0],
            ambient_color[1],
            ambient_color[2],
        );
        (self.gl.Uniform3f)(prog.u_sky_color, sky_color[0], sky_color[1], sky_color[2]);
        (self.gl.Uniform3f)(
            prog.u_ground_color,
            ground_color[0],
            ground_color[1],
            ground_color[2],
        );
        (self.gl.Uniform3f)(prog.u_fog_color, fog_color[0], fog_color[1], fog_color[2]);
        (self.gl.Uniform2f)(prog.u_fog_range, fog_near, fog_far);
        (self.gl.Uniform1i)(prog.u_num_lights, active_lights as GLint);
        if active_lights > 0 {
            (self.gl.Uniform4fv)(
                prog.u_light_rel_rad,
                MAX_POINT_LIGHTS as GLsizei,
                light_rel_rad.as_ptr(),
            );
            (self.gl.Uniform4fv)(
                prog.u_light_col_int,
                MAX_POINT_LIGHTS as GLsizei,
                light_col_int.as_ptr(),
            );
        }
    }

    unsafe fn draw_batch(&self, prog: &WorldProgram, b: &GpuBatch, stats: &mut FrameStats) {
        if b.double_sided {
            (self.gl.Disable)(GL_CULL_FACE);
        } else {
            (self.gl.Enable)(GL_CULL_FACE);
        }
        (self.gl.Uniform1f)(prog.u_unlit, if b.unlit { 1.0 } else { 0.0 });
        (self.gl.BindTexture)(GL_TEXTURE_2D, b.texture);
        (self.gl.BindVertexArray)(b.vao);
        (self.gl.DrawElements)(
            GL_TRIANGLES,
            b.index_count,
            GL_UNSIGNED_INT,
            std::ptr::null(),
        );
        stats.draw_calls += 1;
        stats.triangles += (b.index_count as usize) / 3;
    }

    /// Render the scene (including viewmodel & HUD if provided) into an offscreen FBO of exact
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

        let mut fbo = 0;
        let mut color_rb = 0;
        let mut depth_rb = 0;
        let stats;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];

        unsafe {
            (self.gl.GenFramebuffers)(1, &mut fbo);
            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);

            (self.gl.GenRenderbuffers)(1, &mut color_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, color_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_RGBA8, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_RENDERBUFFER,
                color_rb,
            );

            (self.gl.GenRenderbuffers)(1, &mut depth_rb);
            (self.gl.BindRenderbuffer)(GL_RENDERBUFFER, depth_rb);
            (self.gl.RenderbufferStorage)(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, w, h);
            (self.gl.FramebufferRenderbuffer)(
                GL_FRAMEBUFFER,
                GL_DEPTH_ATTACHMENT,
                GL_RENDERBUFFER,
                depth_rb,
            );

            let status = (self.gl.CheckFramebufferStatus)(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.DeleteRenderbuffers)(1, &depth_rb);
                (self.gl.DeleteRenderbuffers)(1, &color_rb);
                (self.gl.DeleteFramebuffers)(1, &fbo);
                return Err(format!("offscreen FBO incomplete: 0x{status:x}"));
            }

            stats = self.render_into_fbo(fbo, camera, w, h, params);

            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, fbo);
            (self.gl.PixelStorei)(GL_PACK_ALIGNMENT, 1);
            (self.gl.ReadPixels)(
                0,
                0,
                w,
                h,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr() as *mut c_void,
            );

            (self.gl.BindFramebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.DeleteRenderbuffers)(1, &depth_rb);
            (self.gl.DeleteRenderbuffers)(1, &color_rb);
            (self.gl.DeleteFramebuffers)(1, &fbo);
        }

        // Write binary P6 PPM (flipping vertically from OpenGL bottom-left to image top-left).
        let mut f = File::create(out_path.as_ref())
            .map_err(|e| format!("failed to create PPM {}: {e}", out_path.as_ref().display()))?;
        write!(f, "P6\n{w} {h}\n255\n").map_err(|e| format!("PPM header write failed: {e}"))?;
        let mut row_rgb = vec![0u8; (w as usize) * 3];
        for y in (0..h as usize).rev() {
            let row_src = &pixels[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
            for x in 0..w as usize {
                row_rgb[x * 3] = row_src[x * 4];
                row_rgb[x * 3 + 1] = row_src[x * 4 + 1];
                row_rgb[x * 3 + 2] = row_src[x * 4 + 2];
            }
            f.write_all(&row_rgb)
                .map_err(|e| format!("PPM write failed: {e}"))?;
        }
        Ok(stats)
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.clear_world_lod();
        self.clear_scene();
        self.destroy_scale_target();
        if let Some(vm) = self.viewmodel.take() {
            unsafe {
                for b in &vm.batches {
                    delete_gpu_batch(&self.gl, b);
                }
            }
        }
        unsafe {
            for (_, tex) in self.textures.drain() {
                if tex.kind != TexStorageKind::Missing && tex.id != self.missing_tex {
                    (self.gl.DeleteTextures)(1, &tex.id);
                }
            }
        }
        self.hud.destroy(&self.gl);
        unsafe {
            if self.video_tex != 0 {
                (self.gl.DeleteTextures)(1, &self.video_tex);
            }
            (self.gl.DeleteTextures)(1, &self.white_tex);
            (self.gl.DeleteTextures)(1, &self.missing_tex);
            (self.gl.DeleteBuffers)(1, &self.vfx_vbo);
            (self.gl.DeleteVertexArrays)(1, &self.vfx_vao);
            (self.gl.DeleteBuffers)(1, &self.skyline_vbo);
            (self.gl.DeleteBuffers)(1, &self.skyline_ebo);
            (self.gl.DeleteVertexArrays)(1, &self.skyline_vao);
            (self.gl.DeleteVertexArrays)(1, &self.empty_vao);
            (self.gl.DeleteProgram)(self.world_opaque.program);
            (self.gl.DeleteProgram)(self.world_alpha.program);
            (self.gl.DeleteProgram)(self.sky_prog.program);
            (self.gl.DeleteProgram)(self.water_prog.program);
            (self.gl.DeleteProgram)(self.blit_prog.program);
            (self.gl.DeleteProgram)(self.backdrop_prog.program);
        }
    }
}

fn decode_texture_payload(
    path: &str,
    vfs: &Vfs,
    tex_pack: Option<&TexturePack>,
    max_tex: u32,
    compact_tex: bool,
) -> Option<DecodedTexPayload> {
    // 1. Prefer pre-baked mip-chained ETC2 archive (`textures.obtex`) when available.
    if let Some(pack) = tex_pack {
        if let Ok(enc) = pack.read(path) {
            #[cfg(not(target_os = "macos"))]
            {
                return Some(DecodedTexPayload::Etc2Compressed(enc));
            }
            #[cfg(target_os = "macos")]
            {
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

unsafe fn delete_gpu_batch(gl: &Gl, b: &GpuBatch) {
    (gl.DeleteBuffers)(1, &b.ebo);
    (gl.DeleteBuffers)(1, &b.vbo);
    (gl.DeleteVertexArrays)(1, &b.vao);
}

fn upload_water_plane(gl: &Gl, wp: WaterPlane) -> GpuWater {
    let z = wp.height;
    let verts: [[f32; 3]; 6] = [
        [wp.min_x, wp.min_y, z],
        [wp.max_x, wp.min_y, z],
        [wp.max_x, wp.max_y, z],
        [wp.min_x, wp.min_y, z],
        [wp.max_x, wp.max_y, z],
        [wp.min_x, wp.max_y, z],
    ];
    let mut vao = 0;
    let mut vbo = 0;
    unsafe {
        (gl.GenVertexArrays)(1, &mut vao);
        (gl.BindVertexArray)(vao);
        (gl.GenBuffers)(1, &mut vbo);
        (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);
        (gl.BufferData)(
            GL_ARRAY_BUFFER,
            (verts.len() * size_of::<[f32; 3]>()) as GLsizeiptr,
            verts.as_ptr() as *const c_void,
            GL_STATIC_DRAW,
        );
        (gl.EnableVertexAttribArray)(0);
        (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, 12, std::ptr::null());
        (gl.BindVertexArray)(0);
    }
    GpuWater {
        vao,
        vbo,
        vertex_count: 6,
    }
}

fn upload_solid_rgba(gl: &Gl, rgba: [u8; 4]) -> GLuint {
    let mut id = 0;
    unsafe {
        (gl.GenTextures)(1, &mut id);
        (gl.BindTexture)(GL_TEXTURE_2D, id);
        (gl.TexImage2D)(
            GL_TEXTURE_2D,
            0,
            GL_RGBA8 as GLint,
            1,
            1,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            rgba.as_ptr() as *const c_void,
        );
        (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        (gl.TexParameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    }
    id
}

fn upload_mesh(gl: &Gl, verts: &[Vertex], indices: &[u32]) -> (GLuint, GLuint, GLuint) {
    upload_mesh_usage(gl, verts, indices, GL_STATIC_DRAW)
}

fn upload_mesh_usage(
    gl: &Gl,
    verts: &[Vertex],
    indices: &[u32],
    vbo_usage: GLenum,
) -> (GLuint, GLuint, GLuint) {
    let mut vao = 0;
    let mut vbo = 0;
    let mut ebo = 0;
    let stride = size_of::<Vertex>() as GLsizei;

    unsafe {
        (gl.GenVertexArrays)(1, &mut vao);
        (gl.BindVertexArray)(vao);

        (gl.GenBuffers)(1, &mut vbo);
        (gl.BindBuffer)(GL_ARRAY_BUFFER, vbo);
        (gl.BufferData)(
            GL_ARRAY_BUFFER,
            (verts.len() * size_of::<Vertex>()) as GLsizeiptr,
            verts.as_ptr() as *const c_void,
            vbo_usage,
        );

        (gl.GenBuffers)(1, &mut ebo);
        (gl.BindBuffer)(GL_ELEMENT_ARRAY_BUFFER, ebo);
        (gl.BufferData)(
            GL_ELEMENT_ARRAY_BUFFER,
            (indices.len() * size_of::<u32>()) as GLsizeiptr,
            indices.as_ptr() as *const c_void,
            GL_STATIC_DRAW,
        );

        // layout(location=0) pos: [f32; 3] @ offset 0
        (gl.EnableVertexAttribArray)(0);
        (gl.VertexAttribPointer)(0, 3, GL_FLOAT, GL_FALSE, stride, std::ptr::null());
        // layout(location=1) normal: [f32; 3] @ offset 12
        (gl.EnableVertexAttribArray)(1);
        (gl.VertexAttribPointer)(1, 3, GL_FLOAT, GL_FALSE, stride, 12 as *const c_void);
        // layout(location=2) uv: [f32; 2] @ offset 24
        (gl.EnableVertexAttribArray)(2);
        (gl.VertexAttribPointer)(2, 2, GL_FLOAT, GL_FALSE, stride, 24 as *const c_void);
        // layout(location=3) color: [u8; 4] normalized @ offset 32
        (gl.EnableVertexAttribArray)(3);
        (gl.VertexAttribPointer)(3, 4, GL_UNSIGNED_BYTE, GL_TRUE, stride, 32 as *const c_void);

        (gl.BindVertexArray)(0);
    }

    (vao, vbo, ebo)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
