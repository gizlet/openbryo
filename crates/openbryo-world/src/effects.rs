//! Milestone M10b world effects systems:
//! - Persistent surface decals via Bethesda `IPCT` / `IPDS` + `TXST` (`DecalRingBuffer`)
//! - CPU-simulated GPU-instanced particle pool fed by `NiPSys` / `ADDN` + combat bursts (`ParticlePool`)
//! - Authentic `CAMS` / `CPTH` slow-motion cinematic kill-cam (`KillCamController`)

use std::collections::HashMap;

use openbryo_formats::esm::{
    CamsRecord, EsmIndex, IMPACT_MAT_METAL, IMPACT_MAT_ORGANIC, IMPACT_MAT_ORGANIC_BUG,
    IMPACT_MAT_ORGANIC_GLOW, IMPACT_MAT_STONE,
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

    /// Select a matching `CPTH -> CAMS` camera shot from `esm` and activate cinematic slow-motion.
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
        let (shot_id, shot_edid, style, time_mult, duration, target_pct) = match shot {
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
            let safe_dist = match collider.sphere_sweep(look_at, sweep_dir, sweep_len, 10.0) {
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

/// Choose a real `CAMS` camera shot via `CPTH::shot_ids` (matching melee vs ranged/V.A.T.S.),
/// falling back cleanly to `esm.camera_shots`.
pub fn select_cams_shot<'a>(
    esm: &'a EsmIndex,
    kind: KillCamKind,
    seed: u32,
) -> Option<&'a CamsRecord> {
    let mut candidates: Vec<&CamsRecord> = Vec::new();

    // 1. Prefer CAMS referenced by CPTH camera paths whose EDID/action fits `kind`.
    for cpth in esm.camera_paths.values() {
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

    // 2. Broaden to all CAMS records if CPTH filtering yielded none.
    if candidates.is_empty() {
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

    #[test]
    fn kill_cam_selects_cams_clamps_wall_and_cancels() {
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
}
