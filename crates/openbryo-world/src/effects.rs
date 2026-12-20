//! Milestone M10b world effects systems:
//! - Persistent surface decals via Bethesda `IPCT` / `IPDS` + `TXST` (`DecalRingBuffer`)
//! - CPU-simulated GPU-instanced particle pool fed by `NiPSys` / `ADDN` + combat bursts (`ParticlePool`)
//! - Authentic `CAMS` / `CPTH` slow-motion cinematic kill-cam (`KillCamController`)

use std::collections::HashMap;

use openbryo_formats::esm::{
    eval_conditions_with_esm, havok_material_to_impact_index, CamsRecord, ConditionContext, EsmIndex,
    VatsCameraSpace, IMPACT_MAT_DIRT, IMPACT_MAT_GRASS,
    IMPACT_MAT_METAL, IMPACT_MAT_ORGANIC, IMPACT_MAT_ORGANIC_BUG, IMPACT_MAT_ORGANIC_GLOW,
    IMPACT_MAT_STONE, IMPACT_MAT_WATER,
};
use openbryo_formats::math::Vec3;
use openbryo_formats::nif::{NifParticleEmitter, ParticleEmitterShape};

use crate::physics::SpatialCollider;

// ============================================================================
// 1. Persistent Surface Decals (`IPCT` / `IPDS` + `TXST`)
// ============================================================================

pub const DESKTOP_MAX_DECALS: usize = 128;
pub const HANDHELD_MAX_DECALS: usize = 24;
pub const MAX_DECAL_AGE_SEC: f32 = 90.0;

/// One persistent surface-projected impact decal (bullet hole, blood splatter, scorch mark).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceDecal {
    pub pos: Vec3,
    pub normal: Vec3,
    pub tangent: Vec3,
    pub width: f32,
    pub height: f32,
    pub texture_path: Option<String>,
    /// Sub-rectangle `[u0, v0, u1, v1]` in the decal texture (Bethesda `DODT` 2x2 atlas unless `flags & 0x08`).
    pub uv_rect: [f32; 4],
    pub tint: [f32; 4],
    pub age: f32,
    pub is_blood: bool,
}

/// Resolved Bethesda `IPDS -> IPCT -> TXST + SOUN` impact metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedImpact {
    pub impact_id: Option<u32>,
    pub texture_path: Option<String>,
    pub use_2x2_subtextures: bool,
    pub width: f32,
    pub height: f32,
    pub sound_id: Option<u32>,
    pub sound2_id: Option<u32>,
    pub is_blood: bool,
}

#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[inline]
fn hash_unit_f32(seed: u32) -> f32 {
    (hash_u32(seed) & 0x00FF_FFFF) as f32 / 16_777_215.0
}

/// Resolve `WeaponRecord::impact_data_set_id -> IpdsRecord -> material slot -> IpctRecord -> TXST/SOUN`.
/// Falls back cleanly to a ballistic `IPDS` and `Stone`/`Metal` slot when a weapon or material
/// lacks an explicit entry.
pub fn resolve_impact(
    esm: &EsmIndex,
    weapon_id: Option<u32>,
    impact_mat_slot: usize,
    seed: u32,
) -> ResolvedImpact {
    let is_blood = matches!(
        impact_mat_slot,
        IMPACT_MAT_ORGANIC | IMPACT_MAT_ORGANIC_BUG | IMPACT_MAT_ORGANIC_GLOW
    );

    let ipds = weapon_id
        .and_then(|wid| esm.weapons.get(&wid))
        .and_then(|w| w.impact_data_set_id)
        .and_then(|id| esm.impact_data_sets.get(&id))
        .or_else(|| {
            esm.impact_data_sets.values().find(|d| {
                let l = d.edid.to_ascii_lowercase();
                l.contains("bullet") || l.contains("ballistic") || l.contains("rifle")
            })
        })
        .or_else(|| esm.impact_data_sets.values().next());

    let slot = impact_mat_slot.min(11);
    let ipct_id = ipds.and_then(|d| {
        d.impact_ids[slot]
            .or(d.impact_ids[IMPACT_MAT_STONE])
            .or(d.impact_ids[IMPACT_MAT_METAL])
            .or_else(|| d.impact_ids.iter().copied().flatten().next())
    });

    if let Some(ipct) = ipct_id.and_then(|id| esm.impacts.get(&id)) {
        let texture_path = ipct
            .texture_set_id
            .and_then(|tid| esm.resolve_txst_diffuse(tid));
        let u = hash_unit_f32(seed ^ 0xA1B2_C3D4);
        let v = hash_unit_f32(seed ^ 0x5E6F_7081);
        let (min_w, max_w, min_h, max_h) = match ipct.decal {
            Some(dec) if dec.max_width > 0.1 && dec.max_height > 0.1 => (
                dec.min_width.min(dec.max_width),
                dec.max_width.max(dec.min_width),
                dec.min_height.min(dec.max_height),
                dec.max_height.max(dec.min_height),
            ),
            _ if is_blood => (12.0, 24.0, 12.0, 24.0),
            _ => (6.0, 11.0, 6.0, 11.0),
        };
        let width = (min_w + (max_w - min_w) * u).clamp(4.0, 56.0);
        let height = (min_h + (max_h - min_h) * v).clamp(4.0, 56.0);
        let use_2x2_subtextures = texture_path.is_some()
            && ipct.decal.map(|d| (d.flags & 0x08) == 0).unwrap_or(true);
        ResolvedImpact {
            impact_id: Some(ipct.form_id),
            texture_path,
            use_2x2_subtextures,
            width,
            height,
            sound_id: ipct.sound_id,
            sound2_id: ipct.sound2_id,
            is_blood,
        }
    } else {
        let base_sz = if is_blood { 18.0 } else { 8.0 };
        ResolvedImpact {
            impact_id: None,
            texture_path: None,
            use_2x2_subtextures: false,
            width: base_sz,
            height: base_sz,
            sound_id: None,
            sound2_id: None,
            is_blood,
        }
    }
}

impl SurfaceDecal {
    /// Construct a surface-aligned decal offset slightly along `normal` (`+0.35u`) with a
    /// deterministic random roll around `normal`.
    pub fn from_impact(pos: Vec3, normal: Vec3, impact: &ResolvedImpact, seed: u32) -> Self {
        let n = if normal.length_sq() > 1e-6 {
            normal.normalize_or_z()
        } else {
            Vec3::Z
        };
        let ref_up = if n.z.abs() < 0.92 { Vec3::Z } else { Vec3::X };
        let base_t = ref_up.cross(n).normalize_or_z();
        let base_b = n.cross(base_t).normalize_or_z();
        let angle = hash_unit_f32(seed ^ 0x91E1_0DA5) * std::f32::consts::TAU;
        let tangent = base_t
            .scale(angle.cos())
            .add(base_b.scale(angle.sin()))
            .normalize_or_z();
        let uv_rect = if impact.use_2x2_subtextures {
            let h = hash_u32(seed ^ 0x3C6E_F372);
            let col = (h & 1) as f32 * 0.5;
            let row = ((h >> 1) & 1) as f32 * 0.5;
            // Small 1% inset avoids bilinear bleed across 2x2 subtexture boundaries.
            [col + 0.01, row + 0.01, col + 0.49, row + 0.49]
        } else {
            [0.0, 0.0, 1.0, 1.0]
        };
        let tint = if impact.is_blood {
            if impact.texture_path.is_some() {
                [0.88, 0.18, 0.15, 0.94]
            } else {
                [0.62, 0.05, 0.04, 0.92]
            }
        } else if impact.texture_path.is_some() {
            [1.0, 1.0, 1.0, 0.92]
        } else {
            [0.14, 0.12, 0.11, 0.90]
        };
        Self {
            pos: pos.add(n.scale(0.35)),
            normal: n,
            tangent,
            width: impact.width.clamp(3.0, 64.0),
            height: impact.height.clamp(3.0, 64.0),
            texture_path: impact.texture_path.clone(),
            uv_rect,
            tint,
            age: 0.0,
            is_blood: impact.is_blood,
        }
    }
}

/// Bounded ring-buffer of persistent world impact decals (`Desktop`: 128, `Handheld`: 24).
#[derive(Clone, Debug, Default)]
pub struct DecalRingBuffer {
    decals: Vec<SurfaceDecal>,
}

impl DecalRingBuffer {
    pub fn new() -> Self {
        Self { decals: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.decals.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decals.is_empty()
    }

    pub fn decals(&self) -> &[SurfaceDecal] {
        &self.decals
    }

    pub fn clear(&mut self) {
        self.decals.clear();
    }

    pub fn push(&mut self, decal: SurfaceDecal, max_cap: usize) {
        let cap = max_cap.max(1);
        while self.decals.len() >= cap {
            self.decals.remove(0);
        }
        self.decals.push(decal);
    }

    pub fn enforce_cap(&mut self, max_cap: usize) {
        let cap = max_cap.max(1);
        if self.decals.len() > cap {
            let excess = self.decals.len() - cap;
            self.decals.drain(0..excess);
        }
    }

    pub fn step(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        for d in &mut self.decals {
            d.age += dt;
        }
        self.decals.retain(|d| d.age < MAX_DECAL_AGE_SEC);
    }
}

// ============================================================================
// 2. Scene Particle Emitters & GPU-Instanced `ParticlePool` (`NiPSys` / `ADDN`)
// ============================================================================

pub const DESKTOP_MAX_PARTICLES: usize = 1024;
pub const HANDHELD_MAX_PARTICLES: usize = 192;

/// World-placed particle emitter baked into `Scene` / `.obcell` v28 (from NIF `NiPSys` or `ADDN`).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneParticleEmitter {
    pub world_pos: [f32; 3],
    pub emitter: NifParticleEmitter,
    pub sound_id: Option<u32>,
}

/// Compact 32-byte per-instance GPU billboard attribute (`VertexStep::PerInstance`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleInstance {
    /// `(world_x, world_y, world_z, billboard_radius)`
    pub pos_size: [f32; 4],
    /// `(r, g, b, a)` tint & alpha
    pub color: [f32; 4],
}

#[derive(Clone, Debug)]
struct SimParticle {
    pos: Vec3,
    vel: Vec3,
    gravity: Vec3,
    base_size: f32,
    grow_time: f32,
    fade_time: f32,
    age: f32,
    max_age: f32,
    color_start: [f32; 4],
    color_mid: [f32; 4],
    color_end: [f32; 4],
    color_mid_t: f32,
    texture_path: Option<String>,
    additive: bool,
}

impl SimParticle {
    fn eval_color_and_size(&self) -> ([f32; 4], f32) {
        let u = (self.age / self.max_age.max(0.05)).clamp(0.0, 1.0);
        let mid_t = self.color_mid_t.clamp(0.08, 0.92);
        let c = if u <= mid_t {
            let t = u / mid_t;
            lerp_rgba(self.color_start, self.color_mid, t)
        } else {
            let t = (u - mid_t) / (1.0 - mid_t);
            lerp_rgba(self.color_mid, self.color_end, t)
        };
        let grow_scale = if self.grow_time > 0.01 && self.age < self.grow_time {
            (0.25 + 0.75 * (self.age / self.grow_time)).clamp(0.25, 1.0)
        } else {
            1.0
        };
        let fade_rem = self.max_age - self.age;
        let fade_alpha = if self.fade_time > 0.01 && fade_rem < self.fade_time {
            (fade_rem / self.fade_time).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // Smoke gently expands over life; additive fire flickers/tapers slightly.
        let life_expand = if self.additive {
            1.0 + u * 0.25
        } else {
            1.0 + u * 0.90
        };
        let alpha = (c[3] * fade_alpha).clamp(0.0, 1.0);
        ([c[0], c[1], c[2], alpha], self.base_size * grow_scale * life_expand)
    }
}

#[inline]
fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let inv = 1.0 - t;
    [
        a[0] * inv + b[0] * t,
        a[1] * inv + b[1] * t,
        a[2] * inv + b[2] * t,
        a[3] * inv + b[3] * t,
    ]
}

/// CPU-simulated particle pool driven by world `SceneParticleEmitter`s and combat bursts.
#[derive(Clone, Debug)]
pub struct ParticlePool {
    particles: Vec<SimParticle>,
    spawn_accum: Vec<f32>,
    ambient_accum: f32,
    rng: u32,
}

impl Default for ParticlePool {
    fn default() -> Self {
        Self::new()
    }
}

impl ParticlePool {
    pub fn new() -> Self {
        Self {
            particles: Vec::new(),
            spawn_accum: Vec::new(),
            ambient_accum: 0.0,
            rng: 0x51A7_90F3,
        }
    }

    pub fn len(&self) -> usize {
        self.particles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }

    pub fn clear(&mut self) {
        self.particles.clear();
        self.spawn_accum.clear();
        self.ambient_accum = 0.0;
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        if x == 0 {
            x = 0x6D2B_79F5;
        }
        self.rng = x;
        x
    }

    #[inline]
    fn next_unit(&mut self) -> f32 {
        (self.next_u32() & 0x00FF_FFFF) as f32 / 16_777_215.0
    }

    #[inline]
    fn next_signed(&mut self) -> f32 {
        self.next_unit() * 2.0 - 1.0
    }

    fn push_capped(&mut self, p: SimParticle, max_particles: usize) {
        let cap = max_particles.max(1);
        if self.particles.len() >= cap {
            // Evict oldest particle slot in O(1) swap_remove.
            self.particles.swap_remove(0);
        }
        self.particles.push(p);
    }

    /// Advance active particles and spawn new particles from nearby scene emitters, strictly
    /// enforcing `max_particles` (`DESKTOP_MAX_PARTICLES` or `HANDHELD_MAX_PARTICLES`).
    pub fn step(
        &mut self,
        dt: f32,
        emitters: &[SceneParticleEmitter],
        cam_pos: Vec3,
        max_particles: usize,
        max_emit_dist: f32,
    ) {
        let dt = dt.clamp(0.0, 0.1);
        let cap = max_particles.max(1);

        // 1. Integrate living particles.
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.age += dt;
            if p.age >= p.max_age {
                self.particles.swap_remove(i);
                continue;
            }
            p.vel = p.vel.add(p.gravity.scale(dt));
            // Gentle aerodynamic drag prevents runaway velocities on high-buoyancy fire/smoke.
            let drag = (1.0 - 0.85 * dt).clamp(0.5, 1.0);
            p.vel = p.vel.scale(drag);
            p.pos = p.pos.add(p.vel.scale(dt));
            i += 1;
        }

        if self.particles.len() > cap {
            self.particles.truncate(cap);
        }

        if emitters.is_empty() || dt <= 0.0 {
            return;
        }
        if self.spawn_accum.len() != emitters.len() {
            self.spawn_accum.resize(emitters.len(), 0.0);
        }

        let max_dist_sq = max_emit_dist * max_emit_dist;
        for (ei, se) in emitters.iter().enumerate() {
            let origin = Vec3::new(se.world_pos[0], se.world_pos[1], se.world_pos[2]);
            let dx = origin.x - cam_pos.x;
            let dy = origin.y - cam_pos.y;
            let dz = origin.z - cam_pos.z;
            if dx * dx + dy * dy + dz * dz > max_dist_sq {
                continue;
            }

            let em = &se.emitter;
            let rate = em.birth_rate.clamp(0.5, 90.0);
            self.spawn_accum[ei] = (self.spawn_accum[ei] + rate * dt).min(6.0);
            while self.spawn_accum[ei] >= 1.0 {
                self.spawn_accum[ei] -= 1.0;
                if self.particles.len() >= cap {
                    break;
                }
                let p = self.spawn_from_emitter(origin, em);
                self.particles.push(p);
            }
        }
    }

    fn spawn_from_emitter(&mut self, origin: Vec3, em: &NifParticleEmitter) -> SimParticle {
        let local_off = match em.shape {
            ParticleEmitterShape::Box {
                width,
                height,
                depth,
            } => Vec3::new(
                self.next_signed() * width * 0.5,
                self.next_signed() * height * 0.5,
                self.next_signed() * depth * 0.5,
            ),
            ParticleEmitterShape::Cylinder { radius, height } => {
                let ang = self.next_unit() * std::f32::consts::TAU;
                let r = radius * self.next_unit().sqrt();
                Vec3::new(r * ang.cos(), r * ang.sin(), self.next_signed() * height * 0.5)
            }
            ParticleEmitterShape::Sphere { radius } => {
                let ang = self.next_unit() * std::f32::consts::TAU;
                let z = self.next_signed();
                let xy = (1.0 - z * z).max(0.0).sqrt();
                let r = radius * self.next_unit().cbrt();
                Vec3::new(xy * ang.cos() * r, xy * ang.sin() * r, z * r)
            }
        };

        let decl = em.declination + self.next_signed() * em.declination_variation;
        let plan = em.planar_angle + self.next_signed() * em.planar_angle_variation;
        let dir = Vec3::new(
            decl.sin() * plan.cos(),
            decl.sin() * plan.sin(),
            decl.cos(),
        )
        .normalize_or_z();
        let spd = (em.speed + self.next_signed() * em.speed_variation).clamp(2.0, 260.0);
        let life = (em.life_span + self.next_signed() * em.life_span_variation).clamp(0.2, 6.0);
        let rad = (em.initial_radius + self.next_signed() * em.radius_variation).clamp(0.6, 72.0);
        let grav = Vec3::new(
            em.gravity.x.clamp(-300.0, 300.0),
            em.gravity.y.clamp(-300.0, 300.0),
            em.gravity.z.clamp(-300.0, 300.0),
        );

        SimParticle {
            pos: origin.add(local_off),
            vel: dir.scale(spd),
            gravity: grav,
            base_size: rad,
            grow_time: em.grow_time.min(life * 0.5),
            fade_time: em.fade_time.max(life * 0.25).min(life * 0.7),
            age: 0.0,
            max_age: life,
            color_start: em.color_start,
            color_mid: em.color_mid,
            color_end: em.color_end,
            color_mid_t: em.color_mid_t,
            texture_path: em.texture_path.clone(),
            additive: em.additive,
        }
    }

    /// Emit a brief fiery muzzle flash + sparks burst at `pos` along `dir`.
    pub fn spawn_muzzle_flash(&mut self, pos: Vec3, dir: Vec3, max_particles: usize) {
        let fwd = dir.normalize_or_z();
        // Core bright flash puff
        self.push_capped(
            SimParticle {
                pos: pos.add(fwd.scale(6.0)),
                vel: fwd.scale(35.0),
                gravity: Vec3::ZERO,
                base_size: 11.0,
                grow_time: 0.02,
                fade_time: 0.07,
                age: 0.0,
                max_age: 0.09,
                color_start: [1.0, 0.96, 0.78, 0.98],
                color_mid: [1.0, 0.62, 0.16, 0.85],
                color_end: [0.85, 0.25, 0.05, 0.0],
                color_mid_t: 0.4,
                texture_path: None,
                additive: true,
            },
            max_particles,
        );
        // 5 flying muzzle sparks
        for _ in 0..5 {
            let spread = Vec3::new(
                self.next_signed() * 0.45,
                self.next_signed() * 0.45,
                self.next_signed() * 0.45,
            );
            let v = fwd
                .add(spread)
                .normalize_or_z()
                .scale(140.0 + self.next_unit() * 120.0);
            let base_size = 2.5 + self.next_unit() * 2.0;
            let max_age = 0.14 + self.next_unit() * 0.12;
            let p = SimParticle {
                pos: pos.add(fwd.scale(4.0)),
                vel: v,
                gravity: Vec3::new(0.0, 0.0, -280.0),
                base_size,
                grow_time: 0.01,
                fade_time: 0.12,
                age: 0.0,
                max_age,
                color_start: [1.0, 0.92, 0.55, 1.0],
                color_mid: [1.0, 0.55, 0.12, 0.8],
                color_end: [0.6, 0.15, 0.02, 0.0],
                color_mid_t: 0.45,
                texture_path: None,
                additive: true,
            };
            self.push_capped(p, max_particles);
        }
        // 3 soft non-additive gunsmoke wisps rising gently from the muzzle barrel
        for _ in 0..3 {
            let spread = Vec3::new(
                self.next_signed() * 0.38,
                self.next_signed() * 0.38,
                0.20 + self.next_unit() * 0.35,
            );
            let v = fwd
                .scale(0.55)
                .add(spread)
                .normalize_or_z()
                .scale(18.0 + self.next_unit() * 24.0);
            let base_size = 5.0 + self.next_unit() * 4.0;
            let max_age = 0.55 + self.next_unit() * 0.40;
            let p = SimParticle {
                pos: pos.add(fwd.scale(7.0 + self.next_unit() * 4.0)),
                vel: v,
                gravity: Vec3::new(0.0, 0.0, 24.0),
                base_size,
                grow_time: 0.10,
                fade_time: max_age * 0.60,
                age: 0.0,
                max_age,
                color_start: [0.72, 0.70, 0.66, 0.34],
                color_mid: [0.68, 0.66, 0.62, 0.19],
                color_end: [0.58, 0.56, 0.52, 0.0],
                color_mid_t: 0.42,
                texture_path: None,
                additive: false,
            };
            self.push_capped(p, max_particles);
        }
    }

    /// Emit a single airborne crimson blood droplet trailed by a tumbling gore gib.
    pub fn spawn_blood_droplet(&mut self, pos: Vec3, inherit_vel: Vec3, max_particles: usize) {
        let jitter = Vec3::new(
            self.next_signed() * 14.0,
            self.next_signed() * 14.0,
            self.next_signed() * 10.0,
        );
        let p = SimParticle {
            pos,
            vel: inherit_vel.add(jitter),
            gravity: Vec3::new(0.0, 0.0, -340.0),
            base_size: 1.5 + self.next_unit() * 1.4,
            grow_time: 0.02,
            fade_time: 0.18,
            age: 0.0,
            max_age: 0.30 + self.next_unit() * 0.22,
            color_start: [0.68, 0.04, 0.03, 0.88],
            color_mid: [0.46, 0.02, 0.02, 0.65],
            color_end: [0.22, 0.01, 0.01, 0.0],
            color_mid_t: 0.45,
            texture_path: None,
            additive: false,
        };
        self.push_capped(p, max_particles);
    }

    /// Spawn subtle living-world atmospheric motes around `cam_pos`:
    /// - Warm golden indoor floating dust motes in interiors
    /// - Sunlit Mojave pollen during exterior daylight (`6.0..=19.5`)
    /// - Windblown horizontal dust streaks during exterior dust storms
    ///
    /// Strictly respects a 60% particle budget guard (`len() > max_particles * 60 / 100`) so combat
    /// and world `NiPSys` emitters always keep headroom.
    pub fn step_ambient_atmosphere(
        &mut self,
        dt: f32,
        cam_pos: Vec3,
        is_interior: bool,
        is_dust_storm: bool,
        hour: f32,
        max_particles: usize,
    ) {
        if !dt.is_finite() || dt <= 0.0 || max_particles == 0 {
            return;
        }
        let budget = (max_particles * 60) / 100;
        if self.particles.len() > budget {
            return;
        }
        let dt = dt.clamp(0.0, 0.1);
        let (rate, mode) = if is_interior {
            (7.0f32, 0u8)
        } else if is_dust_storm {
            (24.0f32, 2u8)
        } else if (6.0..=19.5).contains(&hour) {
            (5.0f32, 1u8)
        } else {
            return;
        };

        self.ambient_accum = (self.ambient_accum + rate * dt).min(6.0);
        while self.ambient_accum >= 1.0 {
            self.ambient_accum -= 1.0;
            if self.particles.len() > budget {
                break;
            }
            let p = match mode {
                0 => {
                    // Warm golden indoor dust mote floating gently in interior lamp pools
                    let mut ox = self.next_signed() * 210.0;
                    let mut oy = self.next_signed() * 210.0;
                    if ox * ox + oy * oy < 32.0 * 32.0 {
                        ox = if ox >= 0.0 { ox + 42.0 } else { ox - 42.0 };
                        oy = if oy >= 0.0 { oy + 42.0 } else { oy - 42.0 };
                    }
                    let oz = self.next_signed() * 85.0;
                    let max_age = 3.6 + self.next_unit() * 2.8;
                    SimParticle {
                        pos: cam_pos.add(Vec3::new(ox, oy, oz)),
                        vel: Vec3::new(
                            self.next_signed() * 7.5,
                            self.next_signed() * 7.5,
                            -1.5 + self.next_signed() * 3.5,
                        ),
                        gravity: Vec3::new(0.0, 0.0, -0.6),
                        base_size: 1.25 + self.next_unit() * 1.10,
                        grow_time: 0.65,
                        fade_time: 1.1,
                        age: 0.0,
                        max_age,
                        color_start: [1.0, 0.92, 0.70, 0.54],
                        color_mid: [1.0, 0.88, 0.62, 0.45],
                        color_end: [0.92, 0.78, 0.52, 0.0],
                        color_mid_t: 0.50,
                        texture_path: None,
                        additive: true,
                    }
                }
                1 => {
                    // Sunlit Mojave exterior pollen / fine dust drifting on desert breeze
                    let ox = self.next_signed() * 280.0;
                    let oy = self.next_signed() * 280.0;
                    let oz = self.next_signed() * 110.0;
                    let max_age = 3.0 + self.next_unit() * 2.4;
                    SimParticle {
                        pos: cam_pos.add(Vec3::new(ox, oy, oz)),
                        vel: Vec3::new(
                            14.0 + self.next_unit() * 18.0,
                            5.0 + self.next_signed() * 10.0,
                            self.next_signed() * 5.0,
                        ),
                        gravity: Vec3::new(0.0, 0.0, -1.2),
                        base_size: 0.85 + self.next_unit() * 0.85,
                        grow_time: 0.55,
                        fade_time: 0.95,
                        age: 0.0,
                        max_age,
                        color_start: [1.0, 0.94, 0.76, 0.34],
                        color_mid: [0.96, 0.88, 0.64, 0.26],
                        color_end: [0.88, 0.78, 0.54, 0.0],
                        color_mid_t: 0.48,
                        texture_path: None,
                        additive: true,
                    }
                }
                _ => {
                    // Dust storm: windblown horizontal Mojave sand & ochre dust streaks
                    let ox = -260.0 + self.next_unit() * 520.0;
                    let oy = self.next_signed() * 340.0;
                    let oz = -55.0 + self.next_unit() * 185.0;
                    let max_age = 1.3 + self.next_unit() * 1.1;
                    SimParticle {
                        pos: cam_pos.add(Vec3::new(ox, oy, oz)),
                        vel: Vec3::new(
                            155.0 + self.next_unit() * 95.0,
                            45.0 + self.next_signed() * 35.0,
                            -14.0 + self.next_signed() * 10.0,
                        ),
                        gravity: Vec3::new(22.0, 6.0, -6.0),
                        base_size: 5.0 + self.next_unit() * 6.0,
                        grow_time: 0.22,
                        fade_time: 0.55,
                        age: 0.0,
                        max_age,
                        color_start: [0.84, 0.69, 0.48, 0.42],
                        color_mid: [0.76, 0.62, 0.43, 0.30],
                        color_end: [0.66, 0.53, 0.36, 0.0],
                        color_mid_t: 0.45,
                        texture_path: None,
                        additive: false,
                    }
                }
            };
            self.particles.push(p);
        }
    }

    /// Spawn subtle footstep / landing surface puffs:
    /// - Water splash droplets when `submerged_depth > 2.0` or water surface material
    /// - Tan Mojave dust puffs on dirt/sand/grass ground (scaled up on hard landings)
    /// - Suppressed on quiet stone/wood/metal walks (`intensity <= 1.1`)
    pub fn spawn_footstep_puff(
        &mut self,
        foot_pos: Vec3,
        ground_material: u8,
        submerged_depth: f32,
        intensity: f32,
        max_particles: usize,
    ) {
        if max_particles == 0 || !intensity.is_finite() || intensity <= 0.05 {
            return;
        }
        let scale = intensity.clamp(0.35, 2.2);
        let impact_mat = havok_material_to_impact_index(ground_material);
        if submerged_depth > 2.0 || impact_mat == IMPACT_MAT_WATER {
            let count = (3.0 + scale * 4.0).round() as usize;
            let count = count.clamp(3, 10);
            for _ in 0..count {
                let ang = self.next_unit() * std::f32::consts::TAU;
                let r_spd = (24.0 + self.next_unit() * 52.0) * scale.sqrt();
                let z_spd = (58.0 + self.next_unit() * 82.0) * scale.clamp(0.6, 1.6);
                let p = SimParticle {
                    pos: foot_pos.add(Vec3::new(
                        ang.cos() * 4.0,
                        ang.sin() * 4.0,
                        submerged_depth.clamp(1.0, 20.0),
                    )),
                    vel: Vec3::new(ang.cos() * r_spd, ang.sin() * r_spd, z_spd),
                    gravity: Vec3::new(0.0, 0.0, -380.0),
                    base_size: 1.6 + self.next_unit() * 1.9,
                    grow_time: 0.04,
                    fade_time: 0.22,
                    age: 0.0,
                    max_age: 0.34 + self.next_unit() * 0.24,
                    color_start: [0.84, 0.93, 0.96, 0.70],
                    color_mid: [0.76, 0.88, 0.94, 0.45],
                    color_end: [0.70, 0.84, 0.90, 0.0],
                    color_mid_t: 0.45,
                    texture_path: None,
                    additive: false,
                };
                self.push_capped(p, max_particles);
            }
            return;
        }

        let is_dusty = matches!(impact_mat, IMPACT_MAT_DIRT | IMPACT_MAT_GRASS);
        if !is_dusty && scale <= 1.1 {
            // Suppress quiet footsteps on interior stone/wood/metal floors.
            return;
        }
        let count = if is_dusty {
            ((2.0 + scale * 3.0).round() as usize).clamp(2, 8)
        } else {
            // Hard landing scuff on stone/wood/metal
            ((scale * 2.0).round() as usize).clamp(2, 4)
        };
        let alpha = (0.36 * scale.clamp(0.45, 1.35)).min(0.55);
        for _ in 0..count {
            let ang = self.next_unit() * std::f32::consts::TAU;
            let r_spd = (12.0 + self.next_unit() * 24.0) * scale.sqrt();
            let z_spd = (10.0 + self.next_unit() * 22.0) * scale.clamp(0.6, 1.5);
            let p = SimParticle {
                pos: foot_pos.add(Vec3::new(ang.cos() * 5.0, ang.sin() * 5.0, 3.0)),
                vel: Vec3::new(ang.cos() * r_spd, ang.sin() * r_spd, z_spd),
                gravity: Vec3::new(0.0, 0.0, 12.0),
                base_size: (3.4 + self.next_unit() * 3.4) * scale.clamp(0.7, 1.5),
                grow_time: 0.08,
                fade_time: 0.38,
                age: 0.0,
                max_age: 0.48 + self.next_unit() * 0.36,
                color_start: [0.76, 0.67, 0.54, alpha],
                color_mid: [0.66, 0.58, 0.46, alpha * 0.58],
                color_end: [0.54, 0.48, 0.38, 0.0],
                color_mid_t: 0.45,
                texture_path: None,
                additive: false,
            };
            self.push_capped(p, max_particles);
        }
    }

    /// Emit ballistic/melee impact sparks/dust or flesh blood burst at `(pos, normal)`.
    pub fn spawn_impact_sparks(
        &mut self,
        pos: Vec3,
        normal: Vec3,
        is_blood: bool,
        max_particles: usize,
    ) {
        let n = if normal.length_sq() > 1e-6 {
            normal.normalize_or_z()
        } else {
            Vec3::Z
        };
        if is_blood {
            for _ in 0..10 {
                let jitter = Vec3::new(
                    self.next_signed() * 0.75,
                    self.next_signed() * 0.75,
                    self.next_signed() * 0.55 + 0.25,
                );
                let dir = n.add(jitter).normalize_or_z();
                let spd = 45.0 + self.next_unit() * 85.0;
                let base_size = 4.5 + self.next_unit() * 5.0;
                let max_age = 0.35 + self.next_unit() * 0.25;
                let p = SimParticle {
                    pos: pos.add(n.scale(2.0)),
                    vel: dir.scale(spd),
                    gravity: Vec3::new(0.0, 0.0, -320.0),
                    base_size,
                    grow_time: 0.04,
                    fade_time: 0.22,
                    age: 0.0,
                    max_age,
                    color_start: [0.68, 0.05, 0.04, 0.92],
                    color_mid: [0.48, 0.03, 0.03, 0.75],
                    color_end: [0.22, 0.02, 0.02, 0.0],
                    color_mid_t: 0.45,
                    texture_path: None,
                    additive: false,
                };
                self.push_capped(p, max_particles);
            }
        } else {
            // Golden sparks (additive)
            for _ in 0..6 {
                let jitter = Vec3::new(
                    self.next_signed() * 0.85,
                    self.next_signed() * 0.85,
                    self.next_signed() * 0.65 + 0.2,
                );
                let dir = n.add(jitter).normalize_or_z();
                let spd = 85.0 + self.next_unit() * 110.0;
                let base_size = 2.8 + self.next_unit() * 2.2;
                let max_age = 0.22 + self.next_unit() * 0.18;
                let p = SimParticle {
                    pos: pos.add(n.scale(1.5)),
                    vel: dir.scale(spd),
                    gravity: Vec3::new(0.0, 0.0, -360.0),
                    base_size,
                    grow_time: 0.01,
                    fade_time: 0.14,
                    age: 0.0,
                    max_age,
                    color_start: [1.0, 0.92, 0.58, 1.0],
                    color_mid: [1.0, 0.58, 0.18, 0.85],
                    color_end: [0.6, 0.2, 0.05, 0.0],
                    color_mid_t: 0.45,
                    texture_path: None,
                    additive: true,
                };
                self.push_capped(p, max_particles);
            }
            // Dusty puff (alpha)
            for _ in 0..4 {
                let jitter = Vec3::new(
                    self.next_signed() * 0.5,
                    self.next_signed() * 0.5,
                    0.35 + self.next_unit() * 0.4,
                );
                let dir = n.add(jitter).normalize_or_z();
                let spd = 22.0 + self.next_unit() * 26.0;
                let base_size = 7.0 + self.next_unit() * 6.0;
                let max_age = 0.55 + self.next_unit() * 0.35;
                let p = SimParticle {
                    pos: pos.add(n.scale(2.5)),
                    vel: dir.scale(spd),
                    gravity: Vec3::new(0.0, 0.0, 18.0),
                    base_size,
                    grow_time: 0.08,
                    fade_time: 0.35,
                    age: 0.0,
                    max_age,
                    color_start: [0.76, 0.68, 0.56, 0.58],
                    color_mid: [0.62, 0.56, 0.46, 0.36],
                    color_end: [0.48, 0.44, 0.38, 0.0],
                    color_mid_t: 0.45,
                    texture_path: None,
                    additive: false,
                };
                self.push_capped(p, max_particles);
            }
        }
    }

    /// Milestone M11: Emit a visceral arterial blood-mist burst + flying `DEBR` gore gib chunks
    /// on `BPTD` limb sever / head explosion / Bloody Mess!
    pub fn spawn_gore_burst(
        &mut self,
        pos: Vec3,
        normal: Vec3,
        debris_count: u16,
        is_explosion: bool,
        max_particles: usize,
    ) {
        let n = if normal.length_sq() > 1e-6 {
            normal.normalize_or_z()
        } else {
            Vec3::Z
        };
        let mist_n = if is_explosion { 18 } else { 12 };
        for _ in 0..mist_n {
            let jitter = Vec3::new(
                self.next_signed() * 0.95,
                self.next_signed() * 0.95,
                self.next_signed() * 0.65 + 0.45,
            );
            let dir = n.scale(0.65).add(jitter).normalize_or_z();
            let spd = if is_explosion {
                95.0 + self.next_unit() * 145.0
            } else {
                65.0 + self.next_unit() * 110.0
            };
            let base_size = 2.6 + self.next_unit() * if is_explosion { 3.8 } else { 2.8 };
            let max_age = 0.45 + self.next_unit() * 0.40;
            let p = SimParticle {
                pos: pos.add(n.scale(2.5)),
                vel: dir.scale(spd),
                gravity: Vec3::new(0.0, 0.0, -340.0),
                base_size,
                grow_time: 0.04,
                fade_time: 0.28,
                age: 0.0,
                max_age,
                color_start: [0.74, 0.04, 0.03, 0.88],
                color_mid: [0.48, 0.02, 0.02, 0.72],
                color_end: [0.22, 0.01, 0.01, 0.0],
                color_mid_t: 0.45,
                texture_path: None,
                additive: false,
            };
            self.push_capped(p, max_particles);
        }
        // Dense ballistic `DEBR` gib debris chunks arcing outward with stronger gravity.
        let gib_n = (debris_count as usize).clamp(4, 14);
        for _ in 0..gib_n {
            let jitter = Vec3::new(
                self.next_signed() * 1.15,
                self.next_signed() * 1.15,
                0.45 + self.next_unit() * 0.95,
            );
            let dir = n.scale(0.45).add(jitter).normalize_or_z();
            let spd = 115.0 + self.next_unit() * 155.0;
            let base_size = 1.9 + self.next_unit() * 2.2;
            let max_age = 0.65 + self.next_unit() * 0.45;
            let p = SimParticle {
                pos: pos.add(Vec3::new(
                    self.next_signed() * 4.0,
                    self.next_signed() * 4.0,
                    self.next_signed() * 4.0,
                )),
                vel: dir.scale(spd),
                gravity: Vec3::new(0.0, 0.0, -520.0),
                base_size,
                grow_time: 0.02,
                fade_time: 0.25,
                age: 0.0,
                max_age,
                color_start: [0.42, 0.03, 0.03, 0.98],
                color_mid: [0.30, 0.02, 0.02, 0.92],
                color_end: [0.16, 0.01, 0.01, 0.0],
                color_mid_t: 0.55,
                texture_path: None,
                additive: false,
            };
            self.push_capped(p, max_particles);
        }
    }

    /// Emit a fiery explosion fireball + rising dark smoke plume.
    pub fn spawn_explosion_burst(&mut self, pos: Vec3, radius: f32, max_particles: usize) {
        let scale = (radius / 180.0).clamp(0.5, 2.5);
        // Additive fireball
        for _ in 0..18 {
            let dir = Vec3::new(
                self.next_signed(),
                self.next_signed(),
                self.next_unit() * 0.9 + 0.15,
            )
            .normalize_or_z();
            let spd = (60.0 + self.next_unit() * 140.0) * scale;
            let base_size = (18.0 + self.next_unit() * 24.0) * scale;
            let max_age = 0.55 + self.next_unit() * 0.45;
            let p = SimParticle {
                pos: pos.add(dir.scale(8.0 * scale)),
                vel: dir.scale(spd),
                gravity: Vec3::new(0.0, 0.0, 55.0),
                base_size,
                grow_time: 0.08,
                fade_time: 0.45,
                age: 0.0,
                max_age,
                color_start: [1.0, 0.95, 0.72, 1.0],
                color_mid: [1.0, 0.45, 0.08, 0.90],
                color_end: [0.35, 0.08, 0.02, 0.0],
                color_mid_t: 0.38,
                texture_path: None,
                additive: true,
            };
            self.push_capped(p, max_particles);
        }
        // Alpha dark smoke plume
        for _ in 0..14 {
            let dir = Vec3::new(
                self.next_signed() * 0.8,
                self.next_signed() * 0.8,
                0.55 + self.next_unit() * 0.6,
            )
            .normalize_or_z();
            let ox = self.next_signed() * 18.0 * scale;
            let oy = self.next_signed() * 18.0 * scale;
            let spd = (25.0 + self.next_unit() * 55.0) * scale;
            let base_size = (24.0 + self.next_unit() * 20.0) * scale;
            let max_age = 1.4 + self.next_unit() * 1.0;
            let p = SimParticle {
                pos: pos.add(Vec3::new(ox, oy, 12.0 * scale)),
                vel: dir.scale(spd),
                gravity: Vec3::new(0.0, 0.0, 38.0),
                base_size,
                grow_time: 0.25,
                fade_time: 0.9,
                age: 0.0,
                max_age,
                color_start: [0.28, 0.24, 0.20, 0.72],
                color_mid: [0.22, 0.20, 0.18, 0.50],
                color_end: [0.16, 0.15, 0.14, 0.0],
                color_mid_t: 0.45,
                texture_path: None,
                additive: false,
            };
            self.push_capped(p, max_particles);
        }
    }

    /// Partition living particles into `(alpha_batches, additive_batches)` grouped by texture path
    /// (with alpha particles back-to-front sorted by squared distance to `cam_pos`).
    pub fn collect_batches(
        &self,
        cam_pos: Vec3,
    ) -> (
        Vec<(Option<String>, Vec<ParticleInstance>)>,
        Vec<(Option<String>, Vec<ParticleInstance>)>,
    ) {
        let mut alpha_map: HashMap<Option<String>, Vec<(f32, ParticleInstance)>> = HashMap::new();
        let mut add_map: HashMap<Option<String>, Vec<ParticleInstance>> = HashMap::new();

        for p in &self.particles {
            let (color, size) = p.eval_color_and_size();
            if color[3] <= 0.005 || size <= 0.05 {
                continue;
            }
            let inst = ParticleInstance {
                pos_size: [p.pos.x, p.pos.y, p.pos.z, size],
                color,
            };
            if p.additive {
                add_map.entry(p.texture_path.clone()).or_default().push(inst);
            } else {
                let d2 = p.pos.sub(cam_pos).length_sq();
                alpha_map
                    .entry(p.texture_path.clone())
                    .or_default()
                    .push((d2, inst));
            }
        }

        let mut alpha_out = Vec::with_capacity(alpha_map.len());
        for (tex, mut list) in alpha_map {
            list.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
            alpha_out.push((tex, list.into_iter().map(|(_, inst)| inst).collect()));
        }
        let add_out: Vec<_> = add_map.into_iter().collect();
        (alpha_out, add_out)
    }
}

// ============================================================================
// 2b. Physical Bouncing Gore Gibs (`BPTD::NAM1` + `DEBR`) & Brass Shell Casings
// ============================================================================

pub const DESKTOP_MAX_GIBS: usize = 24;
pub const HANDHELD_MAX_GIBS: usize = 8;
pub const DESKTOP_MAX_CASINGS: usize = 16;
pub const HANDHELD_MAX_CASINGS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicsPropKind {
    GoreGib,
    ShellCasing,
}

/// One physically simulated bouncing world prop (3D gore gib chunk or ejected brass shell casing).
#[derive(Clone, Debug)]
pub struct PhysicsProp {
    pub kind: PhysicsPropKind,
    /// Optional VFS/pack NIF model path (empty string selects procedural gib/casing mesh).
    pub model_path: String,
    pub pos: Vec3,
    pub vel: Vec3,
    pub rot_euler: Vec3,
    pub ang_vel: Vec3,
    pub scale: f32,
    pub radius: f32,
    pub age: f32,
    pub max_age: f32,
    pub bounces: u8,
    pub sleeping: bool,
    pub trail_accum: f32,
    pub decal_stamped: bool,
}

impl PhysicsProp {
    /// Current display scale with smooth 1.5s fade-out shrink before expiration.
    #[inline]
    pub fn effective_scale(&self) -> f32 {
        let rem = (self.max_age - self.age).max(0.0);
        let fade = if rem < 1.5 {
            (rem / 1.5).clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.scale * fade
    }
}

/// Bounded pool of physically simulated bouncing gore gibs and brass shell casings.
#[derive(Clone, Debug)]
pub struct PhysicsPropPool {
    props: Vec<PhysicsProp>,
    rng: u32,
}

impl Default for PhysicsPropPool {
    fn default() -> Self {
        Self::new()
    }
}

impl PhysicsPropPool {
    pub fn new() -> Self {
        Self {
            props: Vec::new(),
            rng: 0x9E37_79B9,
        }
    }

    pub fn clear(&mut self) {
        self.props.clear();
    }

    pub fn len(&self) -> usize {
        self.props.len()
    }

    pub fn is_empty(&self) -> bool {
        self.props.is_empty()
    }

    pub fn props(&self) -> &[PhysicsProp] {
        &self.props
    }

    pub fn count_kind(&self, kind: PhysicsPropKind) -> usize {
        self.props.iter().filter(|p| p.kind == kind).count()
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        if x == 0 {
            x = 0x6D2B_79F5;
        }
        self.rng = x;
        x
    }

    #[inline]
    fn next_unit(&mut self) -> f32 {
        (self.next_u32() & 0x00FF_FFFF) as f32 / 16_777_215.0
    }

    #[inline]
    fn next_signed(&mut self) -> f32 {
        self.next_unit() * 2.0 - 1.0
    }

    fn evict_fifo_for_kind(&mut self, kind: PhysicsPropKind, max_cap: usize) {
        let cap = max_cap.max(1);
        while self.count_kind(kind) >= cap {
            if let Some(idx) = self.props.iter().position(|p| p.kind == kind) {
                self.props.remove(idx);
            } else {
                break;
            }
        }
    }

    /// Spawn bouncing 3D gore gibs from `models` (`(model_path, scale)`) around `origin`.
    pub fn spawn_gore_gibs(
        &mut self,
        origin: Vec3,
        blast_dir: Vec3,
        models: &[(String, f32)],
        is_explosion: bool,
        max_gibs: usize,
    ) {
        if models.is_empty() || max_gibs == 0 {
            return;
        }
        let base_dir = if blast_dir.length_sq() > 1e-4 {
            blast_dir.normalize_or_z()
        } else {
            Vec3::Z
        };
        for (model_path, raw_scale) in models {
            self.evict_fifo_for_kind(PhysicsPropKind::GoreGib, max_gibs);
            let scale = if raw_scale.is_finite() && *raw_scale > 0.1 {
                raw_scale.clamp(0.45, 2.5)
            } else {
                1.0
            };
            let spread = Vec3::new(
                self.next_signed() * 1.15,
                self.next_signed() * 1.15,
                0.55 + self.next_unit() * 0.95,
            );
            let launch_dir = base_dir.scale(0.45).add(spread).normalize_or_z();
            let spd = if is_explosion {
                150.0 + self.next_unit() * 170.0
            } else {
                95.0 + self.next_unit() * 140.0
            };
            let jitter_pos = Vec3::new(
                self.next_signed() * 6.0,
                self.next_signed() * 6.0,
                self.next_signed() * 5.0 + 3.0,
            );
            let prop = PhysicsProp {
                kind: PhysicsPropKind::GoreGib,
                model_path: model_path.clone(),
                pos: origin.add(jitter_pos),
                vel: launch_dir.scale(spd),
                rot_euler: Vec3::new(
                    self.next_unit() * std::f32::consts::TAU,
                    self.next_unit() * std::f32::consts::TAU,
                    self.next_unit() * std::f32::consts::TAU,
                ),
                ang_vel: Vec3::new(
                    self.next_signed() * 11.0,
                    self.next_signed() * 11.0,
                    self.next_signed() * 11.0,
                ),
                scale,
                radius: (5.2 * scale).clamp(3.0, 10.0),
                age: 0.0,
                max_age: 20.0,
                bounces: 0,
                sleeping: false,
                trail_accum: 0.0,
                decal_stamped: false,
            };
            self.props.push(prop);
        }
    }

    /// Eject one spinning golden brass shell casing from `eject_pos` up and right of the weapon.
    pub fn spawn_shell_casing(
        &mut self,
        eject_pos: Vec3,
        cam_right: Vec3,
        cam_up: Vec3,
        cam_fwd: Vec3,
        max_casings: usize,
    ) {
        if max_casings == 0 {
            return;
        }
        self.evict_fifo_for_kind(PhysicsPropKind::ShellCasing, max_casings);
        let r_spd = 42.0 + self.next_unit() * 28.0;
        let u_spd = 36.0 + self.next_unit() * 26.0;
        let f_spd = 18.0 + self.next_unit() * 26.0;
        let vel = cam_right
            .scale(r_spd)
            .add(cam_up.scale(u_spd))
            .add(cam_fwd.scale(f_spd));
        let prop = PhysicsProp {
            kind: PhysicsPropKind::ShellCasing,
            model_path: String::new(),
            pos: eject_pos,
            vel,
            rot_euler: Vec3::new(
                self.next_unit() * std::f32::consts::TAU,
                self.next_unit() * std::f32::consts::TAU,
                self.next_unit() * std::f32::consts::TAU,
            ),
            ang_vel: Vec3::new(
                14.0 + self.next_signed() * 14.0,
                18.0 + self.next_signed() * 12.0,
                self.next_signed() * 16.0,
            ),
            scale: 1.0,
            radius: 1.2,
            age: 0.0,
            max_age: 3.5,
            bounces: 0,
            sleeping: false,
            trail_accum: 0.0,
            decal_stamped: false,
        };
        self.props.push(prop);
    }

    /// Advance all physical gibs & casings with swept `SpatialCollider::raycast_hit` bounces,
    /// blood droplet trails, first-bounce floor splatter decals, and sleep settling.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f32,
        collider: &SpatialCollider,
        particles: &mut ParticlePool,
        decals: &mut DecalRingBuffer,
        esm: &EsmIndex,
        decal_seed: &mut u32,
        max_particles: usize,
        max_decals: usize,
    ) {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 || self.props.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.props.len() {
            let prop = &mut self.props[i];
            prop.age += dt;
            if prop.age >= prop.max_age {
                self.props.swap_remove(i);
                continue;
            }
            if !prop.sleeping {
                prop.vel.z -= 760.0 * dt;
                let disp = prop.vel.scale(dt);
                let step_len = disp.length();
                if step_len > 1e-4 {
                    let step_dir = disp.scale(1.0 / step_len);
                    if let Some((hit_pos, hit_n, _t)) =
                        collider.raycast_hit(prop.pos, step_dir, step_len + prop.radius)
                    {
                        let n = if hit_n.length_sq() > 1e-6 {
                            hit_n.normalize_or_z()
                        } else {
                            Vec3::Z
                        };
                        prop.pos = hit_pos.add(n.scale(prop.radius + 0.25));
                        let vn = prop.vel.dot(n);
                        let impact_speed = (-vn).max(0.0);
                        let restitution = match prop.kind {
                            PhysicsPropKind::GoreGib => 0.36,
                            PhysicsPropKind::ShellCasing => 0.48,
                        };
                        let v_normal = n.scale(vn);
                        let v_tangent = prop.vel.sub(v_normal);
                        prop.vel = v_tangent.scale(0.60).sub(v_normal.scale(restitution));
                        prop.ang_vel = prop.ang_vel.scale(0.55);
                        prop.bounces = prop.bounces.saturating_add(1);

                        if prop.kind == PhysicsPropKind::GoreGib
                            && !prop.decal_stamped
                            && prop.bounces == 1
                            && impact_speed > 85.0
                        {
                            prop.decal_stamped = true;
                            *decal_seed = decal_seed.wrapping_add(13);
                            let imp = resolve_impact(esm, None, IMPACT_MAT_ORGANIC, *decal_seed);
                            let mut dec = SurfaceDecal::from_impact(hit_pos, n, &imp, *decal_seed);
                            dec.width = dec.width.clamp(9.0, 16.0);
                            dec.height = dec.height.clamp(9.0, 16.0);
                            decals.push(dec, max_decals);
                        }

                        if prop.bounces >= 3 && prop.vel.length_sq() < 324.0 && n.z > 0.6 {
                            prop.vel = Vec3::ZERO;
                            prop.ang_vel = Vec3::ZERO;
                            prop.sleeping = true;
                        }
                    } else {
                        prop.pos = prop.pos.add(disp);
                    }
                }
                if !prop.sleeping {
                    prop.rot_euler = prop.rot_euler.add(prop.ang_vel.scale(dt));
                    if prop.kind == PhysicsPropKind::GoreGib && prop.age < 1.25 {
                        prop.trail_accum += dt;
                        while prop.trail_accum >= 0.06 {
                            prop.trail_accum -= 0.06;
                            particles.spawn_blood_droplet(
                                prop.pos,
                                prop.vel.scale(0.25),
                                max_particles,
                            );
                        }
                    }
                }
            }
            i += 1;
        }
    }
}

// ============================================================================
// 3. Authentic `CAMS` / `CPTH` Cinematic Kill-Cam (`KillCamController`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillCamKind {
    VatsLethal,
    CriticalKill,
    MeleeKill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillCamStyle {
    TargetOrbit,
    OverShoulder,
    ProjectileChase,
}

#[derive(Clone, Debug)]
pub struct KillCamFrame {
    pub eye: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub fov_y_deg: f32,
    pub time_mult: f32,
    pub shot_edid: String,
    pub style: KillCamStyle,
    pub progress: f32,
}

#[derive(Clone, Debug)]
struct ActiveKillCam {
    shot_id: u32,
    shot_edid: String,
    style: KillCamStyle,
    time_mult: f32,
    duration: f32,
    elapsed: f32,
    attacker_eye: Vec3,
    target_anchor: Vec3,
    orbit_side: f32,
    target_pct: f32,
}

const CAMERA_RADIUS: f32 = 10.0;

/// Measure the horizontal camera rails in the shooter's eye-to-impact frame.
/// A wall may leave the rail itself free but occlude the hit point from it.
/// Sample that second segment independently up to the first occlusion and
/// refine the boundary. Do this once per lethal shot, never per path or frame.
fn vats_camera_space(collider: &SpatialCollider, eye: Vec3, target: Vec3) -> Option<VatsCameraSpace> {
    if (collider.triangle_count() == 0 && collider.terrain().is_empty())
        || !eye.to_array().into_iter().chain(target.to_array()).all(f32::is_finite)
    {
        return None;
    }
    let axis = Vec3::new(target.x - eye.x, target.y - eye.y, 0.0);
    if axis.length_sq() <= 1e-4 || !axis.length_sq().is_finite() {
        return None;
    }
    let forward = axis.normalize_or_z();
    let right = forward.cross(Vec3::Z);
    let mut space = VatsCameraSpace { area_free: [0.0; 4], target_visible: [0.0; 4] };
    let clear_origin = crate::combat::has_los(collider, eye, target);
    for (i, dir) in [right, right.scale(-1.0), forward.scale(-1.0), forward].into_iter().enumerate() {
        let free = collider.sphere_sweep(eye, dir, VatsCameraSpace::LIMIT, CAMERA_RADIUS)
            .map_or(VatsCameraSpace::LIMIT, |(_, _, t)| t);
        space.area_free[i] = free;
        if !clear_origin {
            continue;
        }
        let visible = |offset| crate::combat::has_los(collider, eye.add(dir.scale(offset)), target);
        let mut last = 0.0;
        while last < free {
            let mut next = (last + CAMERA_RADIUS).min(free);
            if !visible(next) {
                for _ in 0..14 {
                    let mid = (last + next) * 0.5;
                    if visible(mid) { last = mid; } else { next = mid; }
                }
                break;
            }
            last = next;
        }
        space.target_visible[i] = last;
    }
    Some(space)
}

/// Manages authentic Bethesda `CPTH`/`CAMS` slow-motion kill-cam playback with wall-sweep clamping
/// and immediate cancel-on-input.
#[derive(Clone, Debug, Default)]
pub struct KillCamController {
    active: Option<ActiveKillCam>,
}

impl KillCamController {
    pub fn new() -> Self {
        Self { active: None }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    #[inline]
    pub fn time_scale(&self) -> f32 {
        self.active.as_ref().map(|a| a.time_mult).unwrap_or(1.0)
    }

    pub fn shot_edid(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.shot_edid.as_str())
    }

    pub fn shot_id(&self) -> Option<u32> {
        self.active.as_ref().map(|a| a.shot_id)
    }

    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Evaluate the path's CTDA list against just this resolved shot. A camera
    /// rejection must not change the shot, inventory, RNG state or current camera.
    #[allow(clippy::too_many_arguments)]
    pub fn try_trigger_vats(
        &mut self,
        esm: &EsmIndex,
        kind: KillCamKind,
        attacker_eye: Vec3,
        target_anchor: Vec3,
        seed: u32,
        collider: &SpatialCollider,
        rpg: &crate::rpg::RpgState,
    ) -> bool {
        let Some(shot) = rpg.world_snapshot.condition_frame().and_then(|f| f.vats) else {
            return false;
        };
        if !rpg.world_snapshot.loaded || shot.fatal != Some(true) {
            return false;
        }
        let Some(target) = shot.target_ref.filter(|id| *id != 0) else { return false };
        let Some(distance) = shot.distance.filter(|d| d.is_finite() && *d >= 0.0) else { return false };
        let mut ctx = rpg.build_condition_context(crate::polish::PLAYER_BASE_ID, None, false, None);
        ctx.distance_to_player = Some(distance);
        ctx.target_ref_id = target;
        ctx.target_base_id = shot.target_base.unwrap_or(0);
        ctx.vats_camera = vats_camera_space(collider, attacker_eye, target_anchor);
        let selected = select_cams_shot_inner(esm, kind, seed, Some(&mut ctx));
        self.start(esm, kind, attacker_eye, target_anchor, seed, selected)
    }

    /// With no live VATS action, only unconditional paths are eligible.
    #[allow(clippy::too_many_arguments)]
    pub fn try_trigger(
        &mut self,
        esm: &EsmIndex,
        kind: KillCamKind,
        attacker_eye: Vec3,
        target_anchor: Vec3,
        seed: u32,
    ) -> bool {
        let shot = select_cams_shot(esm, kind, seed);
        self.start(esm, kind, attacker_eye, target_anchor, seed, shot)
    }

    fn start(
        &mut self,
        esm: &EsmIndex,
        kind: KillCamKind,
        attacker_eye: Vec3,
        target_anchor: Vec3,
        seed: u32,
        shot: Option<&CamsRecord>,
    ) -> bool {
        if !attacker_eye.to_array().into_iter().chain(target_anchor.to_array()).all(f32::is_finite) {
            return false;
        }
        let (shot_id, shot_edid, style, time_mult, duration, target_pct) = match shot {
            None if !esm.camera_paths.is_empty() => return false,
            Some(c) => {
                let style = if c.location == 1 {
                    KillCamStyle::ProjectileChase
                } else if c.location == 0 && c.target == 2 {
                    KillCamStyle::OverShoulder
                } else {
                    KillCamStyle::TargetOrbit
                };
                let tm = if c.global_time_mult.is_finite() && c.global_time_mult > 0.01 {
                    c.global_time_mult.clamp(0.22, 0.45)
                } else {
                    0.30
                };
                let min_t = c.min_time.clamp(0.8, 1.8);
                let max_t = c.max_time.clamp(min_t, 2.2);
                let dur = ((min_t + max_t) * 0.5).clamp(0.8, 2.2);
                let pct = (c.target_pct_between_actors / 100.0).clamp(0.0, 1.0);
                (c.form_id, c.edid.clone(), style, tm, dur, pct)
            }
            None => {
                // Fallback when running against an older Pack v13..v27 without CAMS/CPTH tables.
                let style = match kind {
                    KillCamKind::VatsLethal => KillCamStyle::ProjectileChase,
                    KillCamKind::MeleeKill => KillCamStyle::TargetOrbit,
                    KillCamKind::CriticalKill => KillCamStyle::OverShoulder,
                };
                (0, "FallbackKillCam".to_string(), style, 0.30, 1.4, 0.5)
            }
        };

        let orbit_side = if (hash_u32(seed) & 1) == 0 { 1.0 } else { -1.0 };
        self.active = Some(ActiveKillCam {
            shot_id,
            shot_edid,
            style,
            time_mult,
            duration,
            elapsed: 0.0,
            attacker_eye,
            target_anchor,
            orbit_side,
            target_pct,
        });
        true
    }

    /// Advance the kill-cam by real (unscaled) delta time `dt_real`, computing a wall-safe camera
    /// frame clamped against `collider.sphere_sweep`. Returns `None` once finished.
    pub fn step(
        &mut self,
        dt_real: f32,
        collider: &SpatialCollider,
        live_target_anchor: Option<Vec3>,
    ) -> Option<KillCamFrame> {
        let act = self.active.as_mut()?;
        act.elapsed += dt_real.clamp(0.0, 0.1);
        if act.elapsed >= act.duration {
            self.active = None;
            return None;
        }
        if let Some(live) = live_target_anchor {
            // Smoothly follow ragdolling/collapsing target without jarring snaps.
            act.target_anchor = Vec3::new(
                act.target_anchor.x + (live.x - act.target_anchor.x) * 0.25,
                act.target_anchor.y + (live.y - act.target_anchor.y) * 0.25,
                act.target_anchor.z + (live.z - act.target_anchor.z) * 0.25,
            );
        }

        let t = (act.elapsed / act.duration.max(0.01)).clamp(0.0, 1.0);
        let smooth_t = t * t * (3.0 - 2.0 * t);

        let to_target = act.target_anchor.sub(act.attacker_eye);
        let horiz = Vec3::new(to_target.x, to_target.y, 0.0);
        let fwd = if horiz.length_sq() > 1e-4 {
            horiz.normalize_or_z()
        } else {
            Vec3::Y
        };
        let right = fwd.cross(Vec3::Z).normalize_or_z();

        let (look_at, desired_eye, fov_y_deg) = match act.style {
            KillCamStyle::TargetOrbit => {
                let base_ang = fwd.x.atan2(fwd.y) + std::f32::consts::PI;
                let ang = base_ang + act.orbit_side * (0.45 + smooth_t * 0.95);
                let dist = 135.0 - smooth_t * 24.0;
                let eye = Vec3::new(
                    act.target_anchor.x + ang.sin() * dist,
                    act.target_anchor.y + ang.cos() * dist,
                    act.target_anchor.z + 24.0 - smooth_t * 8.0,
                );
                (act.target_anchor, eye, 52.0)
            }
            KillCamStyle::OverShoulder => {
                let focus = Vec3::new(
                    act.attacker_eye.x
                        + (act.target_anchor.x - act.attacker_eye.x) * (0.65 + 0.35 * act.target_pct),
                    act.attacker_eye.y
                        + (act.target_anchor.y - act.attacker_eye.y) * (0.65 + 0.35 * act.target_pct),
                    act.attacker_eye.z
                        + (act.target_anchor.z - act.attacker_eye.z) * (0.65 + 0.35 * act.target_pct),
                );
                let eye = act
                    .attacker_eye
                    .sub(fwd.scale(52.0 - smooth_t * 28.0))
                    .add(right.scale(act.orbit_side * 34.0))
                    .add(Vec3::new(0.0, 0.0, 14.0));
                (focus, eye, 48.0 - smooth_t * 6.0)
            }
            KillCamStyle::ProjectileChase => {
                let frac = 0.25 + smooth_t * 0.55;
                let base = Vec3::new(
                    act.attacker_eye.x + to_target.x * frac,
                    act.attacker_eye.y + to_target.y * frac,
                    act.attacker_eye.z + to_target.z * frac,
                );
                let eye = base
                    .sub(fwd.scale(68.0))
                    .add(right.scale(act.orbit_side * (26.0 + smooth_t * 18.0)))
                    .add(Vec3::new(0.0, 0.0, 16.0));
                (act.target_anchor, eye, 50.0 - smooth_t * 5.0)
            }
        };

        // Wall-safe sweep from look_at anchor to desired_eye so camera never clips into geometry.
        let sweep_delta = desired_eye.sub(look_at);
        let sweep_len = sweep_delta.length();
        let safe_eye = if sweep_len > 4.0 {
            let sweep_dir = sweep_delta.scale(1.0 / sweep_len);
            let safe_dist = match collider.sphere_sweep(look_at, sweep_dir, sweep_len, CAMERA_RADIUS) {
                Some((_pt, _n, center_t)) => (center_t - 4.0).clamp(sweep_len * 0.18, sweep_len),
                None => sweep_len,
            };
            let mut p = look_at.add(sweep_dir.scale(safe_dist));
            if let Some(gz) = collider.terrain().sample(p.x, p.y) {
                if p.z < gz + 16.0 {
                    p.z = gz + 16.0;
                }
            }
            p
        } else {
            desired_eye
        };

        let look_dir = look_at.sub(safe_eye).normalize_or_z();
        let yaw_deg = look_dir.x.atan2(look_dir.y).to_degrees();
        let pitch_deg = look_dir.z.clamp(-0.98, 0.98).asin().to_degrees();

        Some(KillCamFrame {
            eye: safe_eye,
            yaw_deg,
            pitch_deg,
            fov_y_deg,
            time_mult: act.time_mult,
            shot_edid: act.shot_edid.clone(),
            style: act.style,
            progress: t,
        })
    }
}

/// Without a live action, conditional CPTH records cannot supply camera shots.
pub fn select_cams_shot<'a>(
    esm: &'a EsmIndex,
    kind: KillCamKind,
    seed: u32,
) -> Option<&'a CamsRecord> {
    select_cams_shot_inner(esm, kind, seed, None)
}

fn select_cams_shot_inner<'a>(
    esm: &'a EsmIndex,
    kind: KillCamKind,
    seed: u32,
    mut context: Option<&mut ConditionContext>,
) -> Option<&'a CamsRecord> {
    let mut candidates: Vec<&CamsRecord> = Vec::new();
    for cpth in esm.camera_paths.values() {
        if !cpth.conditions.is_empty() {
            let Some(ctx) = context.as_deref_mut() else { continue };
            // Deterministic per-path roll independent of HashMap iteration and combat RNG.
            ctx.random_percent = Some((hash_u32(seed ^ cpth.form_id) % 100) as f32);
            if !eval_conditions_with_esm(&cpth.conditions, ctx, esm) {
                continue;
            }
        }
        for &sid in &cpth.shot_ids {
            let Some(cams) = esm.camera_shots.get(&sid) else {
                continue;
            };
            let ed = cams.edid.to_ascii_lowercase();
            let is_melee = ed.contains("melee") || ed.contains("unarmed");
            let matches_kind = match kind {
                KillCamKind::MeleeKill => is_melee,
                KillCamKind::VatsLethal | KillCamKind::CriticalKill => {
                    !is_melee && (cams.action == 2 || cams.action == 0 || cams.action == 1)
                }
            };
            if matches_kind {
                candidates.push(cams);
            }
        }
    }

    // Older tables can contain CAMS alone. Never resurrect a rejected CPTH
    // by considering all its shots individually.
    if esm.camera_paths.is_empty() {
        candidates.extend(esm.camera_shots.values());
    }
    if candidates.is_empty() {
        return None;
    }

    // Deterministic selection via sorted form_id + seed.
    candidates.sort_unstable_by_key(|c| c.form_id);
    candidates.dedup_by_key(|c| c.form_id);
    let idx = (hash_u32(seed) as usize) % candidates.len();
    Some(candidates[idx])
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{CamsRecord, CpthRecord, ImpactDecalData, IpctRecord, IpdsRecord, TextureSet};
    use std::path::PathBuf;

    fn empty_esm() -> EsmIndex {
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
    }

    #[test]
    fn decal_ring_buffer_and_ipds_resolver_work() {
        let mut esm = empty_esm();
        esm.texture_sets.insert(
            0x50,
            TextureSet {
                form_id: 0x50,
                edid: "DecalBulletStone".into(),
                diffuse: Some("textures\\decals\\bulletholestone.dds".into()),
                ..Default::default()
            },
        );
        esm.impacts.insert(
            0x40,
            IpctRecord {
                form_id: 0x40,
                edid: "ImpactBulletStone".into(),
                model: None,
                effect_duration: 1.0,
                effect_orientation: 0,
                angle_threshold: 15.0,
                placement_radius: 16.0,
                sound_level: 1,
                flags: 0,
                texture_set_id: Some(0x50),
                sound_id: Some(0x90),
                sound2_id: None,
                decal: Some(ImpactDecalData {
                    min_width: 6.0,
                    max_width: 10.0,
                    min_height: 6.0,
                    max_height: 10.0,
                    depth: 4.0,
                    shininess: 0.0,
                    parallax_scale: 0.0,
                    parallax_passes: 0,
                    flags: 0,
                    color: [255, 255, 255, 255],
                }),
            },
        );
        let mut mats = [None; 12];
        mats[IMPACT_MAT_STONE] = Some(0x40);
        esm.impact_data_sets.insert(
            0x30,
            IpdsRecord {
                form_id: 0x30,
                edid: "WPNImpactDataSetBullet".into(),
                impact_ids: mats,
            },
        );

        let imp = resolve_impact(&esm, None, IMPACT_MAT_STONE, 123);
        assert_eq!(imp.impact_id, Some(0x40));
        assert_eq!(
            imp.texture_path.as_deref(),
            Some("textures\\decals\\bulletholestone.dds")
        );
        assert_eq!(imp.sound_id, Some(0x90));
        assert!((6.0..=10.0).contains(&imp.width));

        let mut ring = DecalRingBuffer::new();
        for i in 0..40 {
            ring.push(
                SurfaceDecal::from_impact(Vec3::new(i as f32, 0.0, 0.0), Vec3::Z, &imp, i),
                HANDHELD_MAX_DECALS,
            );
        }
        assert_eq!(ring.len(), HANDHELD_MAX_DECALS);
    }

    #[test]
    fn particle_pool_enforces_tier_caps_and_advances() {
        let mut pool = ParticlePool::new();
        let emitter = SceneParticleEmitter {
            world_pos: [0.0, 0.0, 0.0],
            sound_id: None,
            emitter: NifParticleEmitter {
                name: "Fire".into(),
                offset: Vec3::ZERO,
                shape: ParticleEmitterShape::Sphere { radius: 8.0 },
                birth_rate: 80.0,
                speed: 40.0,
                speed_variation: 10.0,
                declination: 0.0,
                declination_variation: 0.3,
                planar_angle: 0.0,
                planar_angle_variation: 3.14,
                initial_radius: 12.0,
                radius_variation: 2.0,
                life_span: 1.5,
                life_span_variation: 0.2,
                grow_time: 0.1,
                fade_time: 0.3,
                gravity: Vec3::new(0.0, 0.0, 60.0),
                color_start: [1.0, 0.8, 0.3, 1.0],
                color_mid: [1.0, 0.4, 0.1, 0.8],
                color_end: [0.3, 0.1, 0.05, 0.0],
                color_mid_t: 0.45,
                max_particles: 64,
                texture_path: None,
                additive: true,
            },
        };
        for _ in 0..80 {
            pool.step(0.05, std::slice::from_ref(&emitter), Vec3::ZERO, HANDHELD_MAX_PARTICLES, 2000.0);
        }
        assert!(!pool.is_empty());
        assert!(pool.len() <= HANDHELD_MAX_PARTICLES);
        let (_, add_batches) = pool.collect_batches(Vec3::ZERO);
        assert!(!add_batches.is_empty());
    }

    fn camera_fixture() -> EsmIndex {
        let mut esm = empty_esm();
        esm.camera_shots.insert(
            0x700,
            CamsRecord {
                form_id: 0x700,
                edid: "DocuCamBackLeft01HitC".into(),
                action: 2,
                location: 0,
                target: 2,
                flags: 7,
                player_time_mult: 1.0,
                target_time_mult: 0.1,
                global_time_mult: 0.12, // should clamp to 0.22
                max_time: 2.0,
                min_time: 0.1,
                target_pct_between_actors: 50.0,
            },
        );
        esm.camera_paths.insert(
            0x701,
            CpthRecord {
                form_id: 0x701,
                edid: "VatsHitPath".into(),
                conditions: Vec::new(),
                camera_zoom: 0,
                shot_ids: vec![0x700],
            },
        );
        esm
    }

    #[test]
    fn ctda_vats_camera_clearance_and_los_gate_the_path_without_replaying_the_shot() {
        use openbryo_formats::esm::{Condition, WorldSnapshot};
        use openbryo_formats::factions::VatsConditionState;
        let mut esm = camera_fixture();
        let eye = Vec3::new(0.0, 0.0, 80.0);
        let hit = Vec3::new(0.0, 200.0, 80.0);
        let mut collider = SpatialCollider::default();
        assert_eq!(vats_camera_space(&collider, eye, hit), None);
        // Back wall 50 units behind the shooter. The camera needs 10 units of clearance.
        let mut wall = |x, y, width| {
            let a = Vec3::new(x, y, 0.0);
            let b = Vec3::new(x + width, y, 0.0);
            let c = a.add(Vec3::Z.scale(160.0));
            let d = b.add(Vec3::Z.scale(160.0));
            collider.add_triangle(a, b, c);
            collider.add_triangle(c, b, d);
        };
        wall(-120.0, -50.0, 240.0);
        // Off-axis wall half way to the hit: only the right rail loses LOS at 40.
        wall(20.0, 100.0, 300.0);
        let space = vats_camera_space(&collider, eye, hit).unwrap();
        assert!((space.area_free[2] - 40.0).abs() < 0.01);
        assert!(space.area_free[0] >= 60.0);
        assert!((space.target_visible[0] - 40.0).abs() < 0.01);
        assert!(space.target_visible[1] >= 60.0);
        assert_eq!(vats_camera_space(&collider, eye, eye), None);
        assert_eq!(vats_camera_space(&collider, eye, Vec3::new(f32::NAN, 0.0, 0.0)), None);

        let mut rpg = crate::rpg::RpgState::default();
        let kind = KillCamKind::VatsLethal;
        let mut kc = KillCamController::new();
        let cond = |func_id, comp_val| Condition {
            func_id,
            comp_val,
            operator: 3 << 5,
            param1: 0,
            param2: 0,
            reference: 0,
            run_on: 0,
        };
        let mut world = WorldSnapshot { loaded: true, ..Default::default() };
        let shot = VatsConditionState {
            fatal: Some(true),
            target_ref: Some(34),
            target_height: Some(118.0),
            distance: Some(200.0),
            ..Default::default()
        };
        let rejected = cond(525, 60.0);
        esm.camera_paths.get_mut(&0x701).unwrap().conditions = vec![rejected];
        assert!(!kc.try_trigger(&esm, kind, eye, hit, 1));
        assert!(!kc.try_trigger_vats(&esm, kind, eye, hit, 1, &collider, &rpg));
        world.condition_frame_mut().vats = Some(shot);
        rpg.world_snapshot = std::sync::Arc::new(world);
        assert!(!kc.try_trigger_vats(&esm, kind, eye, hit, 1, &collider, &rpg));
        assert!(!kc.is_active());
        assert_eq!(rpg.world_snapshot.condition_frame().unwrap().vats, Some(shot));
        let ok = [
            cond(518, 60.0), cond(519, 60.0), cond(520, 40.0), cond(521, 60.0),
            cond(526, 60.0), cond(527, 30.0), cond(528, 60.0), cond(235, 118.0),
            Condition { param1: 11, ..cond(408, 1.0) },
        ];
        esm.camera_paths.get_mut(&0x701).unwrap().conditions = ok.to_vec();
        assert!(kc.try_trigger_vats(&esm, kind, eye, hit, 1, &collider, &rpg));
        assert_eq!(kc.shot_id(), Some(0x700));
        for unknown in [
            Condition { param1: 44, ..cond(518, 0.0) },
            Condition { operator: 0, ..cond(525, 0.0) },
            cond(518, 1000.0),
        ] {
            esm.camera_paths.get_mut(&0x701).unwrap().conditions = vec![unknown];
            let empty = SpatialCollider::default();
            let geometry = if unknown.func_id == 525 { &empty } else { &collider };
            assert!(!kc.try_trigger_vats(&esm, kind, eye, hit, 2, geometry, &rpg));
            assert_eq!(kc.shot_id(), Some(0x700));
        }
        kc.cancel();
        esm.camera_paths.clear();
        assert!(kc.try_trigger(&esm, kind, eye, hit, 2));
        assert_eq!(kc.shot_id(), Some(0x700));
    }

    #[test]
    fn kill_cam_selects_cams_clamps_wall_and_cancels() {
        let esm = camera_fixture();
        let mut kc = KillCamController::new();
        assert!(kc.try_trigger(
            &esm,
            KillCamKind::VatsLethal,
            Vec3::new(0.0, 0.0, 120.0),
            Vec3::new(0.0, 260.0, 110.0),
            42,
        ));
        assert!(kc.is_active());
        assert_eq!(kc.shot_edid(), Some("DocuCamBackLeft01HitC"));
        assert!((kc.time_scale() - 0.22).abs() < 1e-5);

        let collider = SpatialCollider::default();
        let frame = kc.step(0.1, &collider, None).expect("kill cam frame");
        assert!(frame.eye.x.is_finite() && frame.fov_y_deg > 30.0);
        kc.cancel();
        assert!(!kc.is_active());
        assert!((kc.time_scale() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn physics_prop_pool_bounces_sleeps_emits_trails_decals_and_enforces_tier_caps() {
        use crate::physics::ColliderTri;
        use crate::terrain::TerrainHeightMap;

        let esm = empty_esm();
        // Flat floor quad at Z = 0 covering [-500..500, -500..500]
        let floor_tris = vec![
            ColliderTri::from_vertices_tagged(
                Vec3::new(-500.0, -500.0, 0.0),
                Vec3::new(500.0, -500.0, 0.0),
                Vec3::new(500.0, 500.0, 0.0),
                2,
                0,
            ),
            ColliderTri::from_vertices_tagged(
                Vec3::new(-500.0, -500.0, 0.0),
                Vec3::new(500.0, 500.0, 0.0),
                Vec3::new(-500.0, 500.0, 0.0),
                2,
                0,
            ),
        ];
        let collider = SpatialCollider::from_triangles_and_terrain(floor_tris, TerrainHeightMap::default());
        let mut pool = PhysicsPropPool::new();
        let mut particles = ParticlePool::new();
        let mut decals = DecalRingBuffer::new();
        let mut seed = 42u32;

        pool.spawn_gore_gibs(
            Vec3::new(0.0, 0.0, 70.0),
            Vec3::new(0.2, 0.0, 1.0),
            &[("".to_string(), 1.0), ("".to_string(), 0.9)],
            false,
            DESKTOP_MAX_GIBS,
        );
        assert_eq!(pool.count_kind(PhysicsPropKind::GoreGib), 2);

        for _ in 0..160 {
            pool.step(
                0.02,
                &collider,
                &mut particles,
                &mut decals,
                &esm,
                &mut seed,
                DESKTOP_MAX_PARTICLES,
                DESKTOP_MAX_DECALS,
            );
        }
        assert!(
            !particles.is_empty(),
            "airborne gore gibs must emit crimson blood droplet trails"
        );
        assert!(
            !decals.is_empty(),
            "first hard gib bounce must stamp a blood splatter SurfaceDecal"
        );
        assert!(
            pool.props().iter().all(|p| p.bounces >= 1 && p.sleeping && p.pos.z >= 0.0),
            "gibs must bounce and settle to sleep above the floor"
        );

        // Verify Handheld & Desktop FIFO cap eviction for gibs and casings.
        let mut hh_pool = PhysicsPropPool::new();
        let many_gibs: Vec<(String, f32)> = (0..30).map(|_| (String::new(), 1.0)).collect();
        hh_pool.spawn_gore_gibs(Vec3::new(0.0, 0.0, 50.0), Vec3::Z, &many_gibs, true, HANDHELD_MAX_GIBS);
        assert_eq!(hh_pool.count_kind(PhysicsPropKind::GoreGib), HANDHELD_MAX_GIBS);
        for _ in 0..20 {
            hh_pool.spawn_shell_casing(Vec3::ZERO, Vec3::X, Vec3::Z, Vec3::Y, HANDHELD_MAX_CASINGS);
        }
        assert_eq!(hh_pool.count_kind(PhysicsPropKind::ShellCasing), HANDHELD_MAX_CASINGS);

        let mut dt_pool = PhysicsPropPool::new();
        dt_pool.spawn_gore_gibs(Vec3::new(0.0, 0.0, 50.0), Vec3::Z, &many_gibs, true, DESKTOP_MAX_GIBS);
        assert_eq!(dt_pool.count_kind(PhysicsPropKind::GoreGib), DESKTOP_MAX_GIBS);
        for _ in 0..24 {
            dt_pool.spawn_shell_casing(Vec3::ZERO, Vec3::X, Vec3::Z, Vec3::Y, DESKTOP_MAX_CASINGS);
        }
        assert_eq!(dt_pool.count_kind(PhysicsPropKind::ShellCasing), DESKTOP_MAX_CASINGS);
    }

    #[test]
    fn ambient_atmosphere_respects_60pct_budget_and_footsteps_and_gunsmoke_spawn() {
        let mut pool = ParticlePool::new();
        // Muzzle flash emits core flash + 5 sparks (additive) + 3 gunsmoke wisps (non-additive) = 9
        pool.spawn_muzzle_flash(Vec3::ZERO, Vec3::Y, DESKTOP_MAX_PARTICLES);
        assert_eq!(pool.len(), 9);
        let (alpha_b, add_b) = pool.collect_batches(Vec3::new(0.0, -50.0, 0.0));
        let alpha_n: usize = alpha_b.iter().map(|(_, v)| v.len()).sum();
        let add_n: usize = add_b.iter().map(|(_, v)| v.len()).sum();
        assert_eq!(alpha_n, 3, "expected 3 non-additive gunsmoke wisps");
        assert_eq!(add_n, 6, "expected flash + 5 sparks");

        // Ambient atmosphere respects 60% budget cap strictly.
        pool.clear();
        let cap = 50usize;
        let budget = (cap * 60) / 100; // 30
        for _ in 0..120 {
            pool.step_ambient_atmosphere(0.05, Vec3::ZERO, true, false, 14.0, cap);
        }
        assert!(
            pool.len() > 0 && pool.len() <= budget + 1,
            "ambient motes must respect 60% budget ({budget}), got {}",
            pool.len()
        );
        // Once over 60% budget, ambient spawns stop completely.
        while pool.len() <= budget {
            pool.spawn_blood_droplet(Vec3::ZERO, Vec3::ZERO, cap);
        }
        let before = pool.len();
        pool.step_ambient_atmosphere(0.1, Vec3::ZERO, false, true, 14.0, cap);
        assert_eq!(pool.len(), before, "ambient must skip when > 60% budget");

        // Footstep puffs: quiet stone walk suppressed; dirt walk spawns dust; water spawns droplets.
        pool.clear();
        pool.spawn_footstep_puff(Vec3::ZERO, 0, 0.0, 0.65, DESKTOP_MAX_PARTICLES);
        assert_eq!(pool.len(), 0, "quiet stone walk must suppress dust puffs");
        pool.spawn_footstep_puff(Vec3::ZERO, 2, 0.0, 0.8, DESKTOP_MAX_PARTICLES);
        let dirt_n = pool.len();
        assert!(dirt_n >= 2, "dirt walk must spawn tan Mojave dust puffs");
        pool.clear();
        pool.spawn_footstep_puff(Vec3::ZERO, 0, 8.0, 0.8, DESKTOP_MAX_PARTICLES);
        assert!(pool.len() >= 3, "submerged_depth > 2.0 must spawn water splash droplets");
    }
}
