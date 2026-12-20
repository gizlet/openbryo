//! Authentic Fallout: New Vegas experience systems (PR #14):
//! - Bed wake-up POV camera effect (`WakeupPovState`), started by the opening quest's data
//! - Real data-driven Pip-Boy Local Map (`LocalMapData` from `NAVM` + `STAT` footprints + `XTEL` doors + NPCs)
//! - Authentic `XOWN` ownership, crimson Stealing, and witness detection and GMST theft karma
//! - `FURN` Chair sitting & Bed sleeping / Wait anywhere advancing time & Radiant AI `PACK` schedules
//! - Interactive world tabletop Radios (`ACTI` toggle state)
//! - Expressive NPC speaking head-nod & conversational upper-body rhythm (`step_speaking_motion`)

use openbryo_formats::esm::{EsmIndex, FurnitureKind};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::gameplay::PlacedExplosive;
use crate::layer3::GmstRules;
use crate::physics::{PlayerController, PLAYER_STAND_EYE};
use crate::radiant::{actor_facing_yaw_rad, slerp_yaw_rad, RadiantAiState};
use crate::rpg::{
    actor_perception, compute_stealth_state_full, StealthMovementKind, ActorAiState, ActorRuntime, InventoryItem, RpgState,
    Skill, StealthState,
};
use crate::scene::{ActivatorInstance, ContainerInstance, FurnitureInstance, Scene, WorldItemInstance};
use crate::script::{CAPS_FORM_ID, PLAYER_REF_ID};
use crate::stage2::{advance_hardcore_needs, HardcoreTickEvents};

pub const PLAYER_BASE_ID: u32 = 0x0000_0007;
pub const WITNESS_ALERT_RADIUS: f32 = 550.0;

// ============================================================================
// 1. Doc Mitchell Clinic Bed Wake-Up POV Sequence (~2.4s)
// ============================================================================

/// Camera & eyelid state snapshot produced by [`WakeupPovState::sample`].
#[derive(Clone, Copy, Debug)]
pub struct WakeupPovSample {
    pub eye_pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    /// Warm dark eyelid vignette strength (`0.0` = fully open, `1.0` = closed).
    pub eyelid_alpha: f32,
    pub finished: bool,
}

/// Pure camera effect: bed wake-up POV (`~2.4s`). It needs no actor identity; it is anchored to
/// the player's current stand pose (placed by the opening quest's `MoveTo` marker) and the
/// nearest `FURN` bed in the cell.
/// 1. `0.00s..0.50s`: Eyelids part open lying supine on the bed (`pitch ≈ +48°`, low bed eye height).
/// 2. `0.50s..0.90s`: Brief groggy blink (`0.68s` closes eyelids briefly, opens crisp by `0.90s`).
/// 3. `0.90s..2.40s`: Smooth rise & pitch-down from supine (`+48°`) to the stand pose (`~0°`)
///    before handing full control to the player.
#[derive(Clone, Copy, Debug)]
pub struct WakeupPovState {
    pub elapsed: f32,
    pub duration: f32,
    pub bed_eye_pos: Vec3,
    pub start_yaw_deg: f32,
    pub start_pitch_deg: f32,
    pub stand_foot_pos: Vec3,
    pub stand_yaw_deg: f32,
    pub stand_pitch_deg: f32,
    pub finished: bool,
}

impl WakeupPovState {
    pub const DURATION_SECS: f32 = 2.40;
    pub const SUPINE_PITCH_DEG: f32 = 48.0;

    /// Build the wake-up POV anchored to the bed nearest `stand_player`'s current stand pose.
    pub fn from_stand_pose(scene: &Scene, stand_player: &PlayerController) -> Self {
        let stand_foot = stand_player.foot_pos;
        let stand_yaw = stand_player.yaw_deg;
        let stand_pitch = stand_player.pitch_deg;

        // Locate the bed nearest the player's bedside stand position.
        let anchor = stand_foot;

        let bed_pos = scene
            .furniture
            .iter()
            .filter(|f| f.kind == FurnitureKind::Bed)
            .min_by(|a, b| {
                let da = (a.pos.x - anchor.x).hypot(a.pos.y - anchor.y);
                let db = (b.pos.x - anchor.x).hypot(b.pos.y - anchor.y);
                // (nearest to the stand position)
                da.total_cmp(&db)
            })
            .map(|b| b.pos)
            .or_else(|| {
                // Fallback from scene markers if furniture list wasn't populated
                scene
                    .markers
                    .iter()
                    .find(|m| m.edid.to_ascii_lowercase().contains("playerstart"))
                    .map(|m| Vec3::new(m.pos.x, m.pos.y + 38.0, m.pos.z + 32.0))
            });

        let bed_eye_pos = if let Some(bp) = bed_pos {
            // Lie supine near the pillow side looking toward the stand pose.
            let dx = anchor.x - bp.x;
            let dy = anchor.y - bp.y;
            let len = dx.hypot(dy).max(1.0);
            let toward_x = dx / len;
            let toward_y = dy / len;
            Vec3::new(
                bp.x + toward_x * 16.0,
                bp.y + toward_y * 16.0,
                (stand_foot.z + 58.0).max(bp.z + 26.0),
            )
        } else {
            let yaw_r = stand_yaw.to_radians();
            Vec3::new(
                stand_foot.x - yaw_r.sin() * 28.0,
                stand_foot.y - yaw_r.cos() * 28.0,
                stand_foot.z + 58.0,
            )
        };

        // Slight natural head offset while lying on pillow, slewing cleanly into the stand yaw.
        let start_yaw_deg = (stand_yaw - 10.0).rem_euclid(360.0);

        Self {
            elapsed: 0.0,
            duration: Self::DURATION_SECS,
            bed_eye_pos,
            start_yaw_deg,
            start_pitch_deg: Self::SUPINE_PITCH_DEG,
            stand_foot_pos: stand_foot,
            stand_yaw_deg: stand_yaw,
            stand_pitch_deg: stand_pitch,
            finished: false,
        }
    }

    pub fn skip(&mut self) {
        self.elapsed = self.duration;
        self.finished = true;
    }

    pub fn tick(&mut self, dt: f32) -> WakeupPovSample {
        if !self.finished {
            self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
            if self.elapsed >= self.duration {
                self.finished = true;
            }
        }
        self.sample()
    }

    pub fn sample(&self) -> WakeupPovSample {
        let t = self.elapsed.clamp(0.0, self.duration);

        // Eyelid envelope:
        // 0.00..0.50: opening 1.0 -> 0.16
        // 0.50..0.70: waking blink closes 0.16 -> 0.86
        // 0.70..0.95: blink opens cleanly 0.86 -> 0.0
        // 0.95..2.40: fully open (0.0)
        let eyelid_alpha = if t < 0.50 {
            let u = smoothstep(t / 0.50);
            1.0 - 0.84 * u
        } else if t < 0.70 {
            let u = smoothstep((t - 0.50) / 0.20);
            0.16 + 0.70 * u
        } else if t < 0.95 {
            let u = smoothstep((t - 0.70) / 0.25);
            0.86 * (1.0 - u)
        } else {
            0.0
        };

        // Rise & pitch-level transition from 0.90s -> 2.40s
        let rise_u = if t <= 0.90 {
            0.0
        } else {
            smoothstep(((t - 0.90) / (self.duration - 0.90).max(0.1)).clamp(0.0, 1.0))
        };

        let stand_eye = Vec3::new(
            self.stand_foot_pos.x,
            self.stand_foot_pos.y,
            self.stand_foot_pos.z + PLAYER_STAND_EYE,
        );
        let eye_pos = Vec3::new(
            self.bed_eye_pos.x + (stand_eye.x - self.bed_eye_pos.x) * rise_u,
            self.bed_eye_pos.y + (stand_eye.y - self.bed_eye_pos.y) * rise_u,
            self.bed_eye_pos.z + (stand_eye.z - self.bed_eye_pos.z) * rise_u,
        );

        let sway_yaw = if rise_u < 0.5 {
            (t * 2.2).sin() * 1.4 * (1.0 - rise_u * 2.0)
        } else {
            0.0
        };
        let yaw_diff = (self.stand_yaw_deg - self.start_yaw_deg + 540.0).rem_euclid(360.0) - 180.0;
        let yaw_deg = (self.start_yaw_deg + yaw_diff * rise_u + sway_yaw).rem_euclid(360.0);
        let pitch_deg = self.start_pitch_deg + (self.stand_pitch_deg - self.start_pitch_deg) * rise_u;

        WakeupPovSample {
            eye_pos,
            yaw_deg,
            pitch_deg,
            eyelid_alpha,
            finished: self.finished,
        }
    }

    /// Apply current wake-up pose cleanly onto `player` (keeping `foot_pos` synced on finish).
    pub fn apply_to_player(&self, player: &mut PlayerController) -> WakeupPovSample {
        let s = self.sample();
        player.yaw_deg = s.yaw_deg;
        player.pitch_deg = s.pitch_deg;
        if s.finished {
            player.foot_pos = self.stand_foot_pos;
            player.last_safe_foot = self.stand_foot_pos;
            player.vel = Vec3::ZERO;
            player.grounded = true;
            player.is_seated = false;
        } else {
            player.foot_pos = Vec3::new(s.eye_pos.x, s.eye_pos.y, s.eye_pos.z - PLAYER_STAND_EYE);
        }
        s
    }
}

#[inline]
fn smoothstep(x: f32) -> f32 {
    let c = x.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

// ============================================================================
// 2. Real Data-Driven Pip-Boy Local Map (`LocalMapData`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalMapNpcKind {
    Friendly,
    Hostile,
    QuestTarget,
}

#[derive(Clone, Debug)]
pub struct LocalMapDoor {
    pub x: f32,
    pub y: f32,
    pub label_en: String,
    pub label_zh: String,
}

#[derive(Clone, Debug)]
pub struct LocalMapNpc {
    pub x: f32,
    pub y: f32,
    pub name: String,
    pub kind: LocalMapNpcKind,
}

/// Top-down 2D Local Map constructed directly from active cell `NAVM`, `STAT` building footprints,
/// `XTEL` door portals, living NPCs, Courier heading, and active tracked quest waypoint.
#[derive(Clone, Debug)]
pub struct LocalMapData {
    pub location_name: String,
    pub is_interior: bool,
    /// Walkable `NAVM` floor triangles `[[x0,y0], [x1,y1], [x2,y2]]` in world XY.
    pub nav_tris: Vec<[[f32; 2]; 3]>,
    /// True room/road perimeter edges (`neighbor == 0xFFFF`) `[x0, y0, x1, y1]`.
    pub border_edges: Vec<[f32; 4]>,
    /// Major static building footprints `[min_x, min_y, max_x, max_y]`.
    pub buildings: Vec<[f32; 4]>,
    /// Interactive `XTEL` door portals.
    pub doors: Vec<LocalMapDoor>,
    /// Living actors in the active scene.
    pub npcs: Vec<LocalMapNpc>,
    /// Bed positions `[x, y]` for interior landmark awareness.
    pub beds: Vec<[f32; 2]>,
    pub player_xy: [f32; 2],
    pub player_yaw_deg: f32,
    pub quest_xy: Option<[f32; 2]>,
    /// World XY bounds `[min_x, min_y, max_x, max_y]` auto-fitted for default zoom `1.0x`.
    pub bounds: [f32; 4],
}

impl LocalMapData {
    /// Build a complete `LocalMapData` from live scene + player + actor runtimes + optional quest target XY.
    pub fn build(
        scene: &Scene,
        player_foot_pos: Vec3,
        player_yaw_deg: f32,
        runtimes: &[ActorRuntime],
        quest_target_xy: Option<[f32; 2]>,
        quest_target_actor_idx: Option<usize>,
    ) -> Self {
        let mut nav_tris: Vec<[[f32; 2]; 3]> = Vec::new();
        let mut border_edges: Vec<[f32; 4]> = Vec::new();

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut expand = |x: f32, y: f32| {
            if x.is_finite() && y.is_finite() {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        };

        // For sprawling exteriors, keep local map crisp and fast around the Courier (radius ~4800u).
        let ext_clip_radius = if scene.is_interior { 1.0e8f32 } else { 4800.0f32 };
        let ext_clip_r2 = ext_clip_radius * ext_clip_radius;

        for nav in &scene.navmeshes {
            let vlen = nav.vertices.len();
            for tri in &nav.triangles {
                let (i0, i1, i2) = (tri.verts[0] as usize, tri.verts[1] as usize, tri.verts[2] as usize);
                if i0 >= vlen || i1 >= vlen || i2 >= vlen {
                    continue;
                }
                let p0 = [nav.vertices[i0][0], nav.vertices[i0][1]];
                let p1 = [nav.vertices[i1][0], nav.vertices[i1][1]];
                let p2 = [nav.vertices[i2][0], nav.vertices[i2][1]];

                if !scene.is_interior {
                    let cx = (p0[0] + p1[0] + p2[0]) / 3.0;
                    let cy = (p0[1] + p1[1] + p2[1]) / 3.0;
                    let dx = cx - player_foot_pos.x;
                    let dy = cy - player_foot_pos.y;
                    if dx * dx + dy * dy > ext_clip_r2 {
                        continue;
                    }
                }

                nav_tris.push([p0, p1, p2]);
                expand(p0[0], p0[1]);
                expand(p1[0], p1[1]);
                expand(p2[0], p2[1]);

                let pts = [p0, p1, p2];
                for e in 0..3 {
                    if tri.neighbors[e] == 0xFFFF {
                        let a = pts[e];
                        let b = pts[(e + 1) % 3];
                        border_edges.push([a[0], a[1], b[0], b[1]]);
                    }
                }
            }
        }

        // Building footprints (exterior landmark clarity)
        let mut buildings = Vec::new();
        for &fp in &scene.building_footprints {
            if !scene.is_interior {
                let cx = 0.5 * (fp[0] + fp[2]);
                let cy = 0.5 * (fp[1] + fp[3]);
                let dx = cx - player_foot_pos.x;
                let dy = cy - player_foot_pos.y;
                if dx * dx + dy * dy > ext_clip_r2 {
                    continue;
                }
            }
            buildings.push(fp);
            expand(fp[0], fp[1]);
            expand(fp[2], fp[3]);
        }

        // Interactive XTEL doors with crisp short bilingual destination labels (EDID-first!)
        let mut doors = Vec::new();
        for d in &scene.doors {
            let (label_en, label_zh) = short_door_labels_for_door(d);
            doors.push(LocalMapDoor {
                x: d.pos.x,
                y: d.pos.y,
                label_en,
                label_zh,
            });
            if scene.is_interior
                || (d.pos.x - player_foot_pos.x).hypot(d.pos.y - player_foot_pos.y) <= ext_clip_radius
            {
                expand(d.pos.x, d.pos.y);
            }
        }

        // Living active NPCs
        let mut npcs = Vec::new();
        for (i, (a, rt)) in scene.actors.iter().zip(runtimes.iter()).enumerate() {
            if !rt.is_alive_active() {
                continue;
            }
            if !scene.is_interior
                && (rt.pos.x - player_foot_pos.x).hypot(rt.pos.y - player_foot_pos.y) > ext_clip_radius
            {
                continue;
            }
            let kind = if quest_target_actor_idx == Some(i) {
                LocalMapNpcKind::QuestTarget
            } else if rt.hostile {
                LocalMapNpcKind::Hostile
            } else {
                LocalMapNpcKind::Friendly
            };
            npcs.push(LocalMapNpc {
                x: rt.pos.x,
                y: rt.pos.y,
                name: a.name.clone(),
                kind,
            });
        }

        let beds: Vec<[f32; 2]> = scene
            .furniture
            .iter()
            .filter(|f| f.kind == FurnitureKind::Bed)
            .map(|f| [f.pos.x, f.pos.y])
            .collect();

        expand(player_foot_pos.x, player_foot_pos.y);

        // Compute clean default viewport bounds
        let bounds = if scene.is_interior && min_x.is_finite() && max_x > min_x + 20.0 {
            let pad_x = ((max_x - min_x) * 0.10).max(90.0);
            let pad_y = ((max_y - min_y) * 0.10).max(90.0);
            [min_x - pad_x, min_y - pad_y, max_x + pad_x, max_y + pad_y]
        } else {
            // Exterior: center neatly around Courier with a 2800u town-scale local view!
            let half = 2800.0f32;
            [
                player_foot_pos.x - half,
                player_foot_pos.y - half,
                player_foot_pos.x + half,
                player_foot_pos.y + half,
            ]
        };

        Self {
            location_name: scene.display_name.clone(),
            is_interior: scene.is_interior,
            nav_tris,
            border_edges,
            buildings,
            doors,
            npcs,
            beds,
            player_xy: [player_foot_pos.x, player_foot_pos.y],
            player_yaw_deg,
            quest_xy: quest_target_xy,
            bounds,
        }
    }
}

/// Language-agnostic door label resolver matching `DoorCellTarget` EDID first, while preserving
/// localized ESM display names (e.g. Chinese `FULL` from `zh-hans/FalloutNV.esm`) on the Zh slot!
pub fn short_door_labels_for_door(door: &crate::scene::DoorInstance) -> (String, String) {
    // Labels come from the `XTEL` destination cell's `FULL` name (localized ESMs supply Zh text).
    short_door_labels(&door.dest_cell_name, &door.name)
}

pub fn short_door_labels(dest_cell_name: &str, door_name: &str) -> (String, String) {
    let raw = if !dest_cell_name.trim().is_empty() {
        dest_cell_name.trim()
    } else {
        door_name.trim()
    };
    let low = raw.to_ascii_lowercase();
    if low.contains("prospector saloon") || low.contains("gsprospectorsaloon") {
        ("Prospector Saloon".into(), "探矿者酒馆".into())
    } else if low.contains("general store") || low.contains("gsgeneralstore") {
        ("General Store".into(), "杂货店".into())
    } else if low.contains("gas station") || low.contains("gsgasstation") {
        ("Gas Station".into(), "加油站".into())
    } else if low.contains("doc mitchell") || low.contains("gsdocmitchell") {
        ("Doc's Clinic".into(), "米切尔诊所".into())
    } else if low.contains("schoolhouse") || low.contains("gsschoolhouse") {
        ("Schoolhouse".into(), "清泉小学".into())
    } else if low.contains("victor") || low.contains("gsshackvictor") {
        ("Victor's Shack".into(), "维克多小屋".into())
    } else if low.contains("goodsprings") || low.contains("mojave") || low.contains("wasteland") {
        ("Goodsprings".into(), "清泉镇".into())
    } else if low.contains("settler") || low.contains("house") || low.contains("trailer") {
        ("House".into(), "民居".into())
    } else if raw.is_empty() {
        ("Exit".into(), "出口".into())
    } else {
        (raw.to_string(), raw.to_string())
    }
}

// ============================================================================
// 3. Ownership (`XOWN`) Red-Text Stealing & Witness Alert
// ============================================================================

/// Returns `true` if taking an item/container with `owner_id` inside `scene` constitutes stealing.
/// Ownership is purely data-driven (`XOWN` on the ref, else the cell's owner, plus runtime
/// `SetOwnership`/`SetCellOwnership` overrides). Items owned by the player or by an
/// already-defeated (dead) NPC are free to take.
pub fn is_theft_for_owner(owner_id: Option<u32>, scene: &Scene, runtimes: &[ActorRuntime]) -> bool {
    let Some(oid) = owner_id else {
        return false;
    };
    if oid == 0 || oid == PLAYER_REF_ID || oid == PLAYER_BASE_ID {
        return false;
    }
    // If the owning NPC is present in the scene and has been defeated, taking their stuff isn't theft.
    let owner_dead_here = scene
        .actors
        .iter()
        .zip(runtimes.iter())
        .any(|(a, rt)| (a.form_id == oid || a.base_id == oid) && rt.state == ActorAiState::Dead);
    if owner_dead_here {
        return false;
    }
    true
}

/// Resolve effective ownership for a world ref considering runtime `SetOwnership`,
/// `ClearOwnership`, `SetCellOwnership`, and `SetCellPublicFlag` overrides in `rpg`.
pub fn resolve_effective_owner(
    ref_id: u32,
    static_owner_id: Option<u32>,
    scene: &Scene,
    rpg: &RpgState,
) -> Option<u32> {
    if let Some(&override_opt) = rpg.ref_ownership_overrides.get(&ref_id) {
        return override_opt;
    }
    if let Some(cid) = scene.cell_form_id {
        if let Some(&is_public) = rpg.cell_public_overrides.get(&cid) {
            if is_public && static_owner_id.is_none() {
                return None;
            }
        }
        if let Some(&cell_ov) = rpg.cell_ownership_overrides.get(&cid) {
            return cell_ov;
        }
        if let Some(&is_public) = rpg.cell_public_overrides.get(&cid) {
            if is_public {
                return None;
            }
        }
    }
    static_owner_id.or(scene.cell_owner_id)
}

pub fn is_item_stealing(item: &WorldItemInstance, scene: &Scene, runtimes: &[ActorRuntime]) -> bool {
    is_theft_for_owner(item.owner_id, scene, runtimes)
}

pub fn is_item_stealing_with_rpg(
    item: &WorldItemInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    rpg: &RpgState,
) -> bool {
    let eff_owner = resolve_effective_owner(item.form_id, item.owner_id, scene, rpg);
    is_theft_for_owner(eff_owner, scene, runtimes)
}

pub fn is_container_stealing(
    cont: &ContainerInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
) -> bool {
    is_theft_for_owner(cont.owner_id, scene, runtimes)
}

pub fn is_container_stealing_with_rpg(
    cont: &ContainerInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    rpg: &RpgState,
) -> bool {
    let eff_owner = resolve_effective_owner(cont.form_id, cont.owner_id, scene, rpg);
    is_theft_for_owner(eff_owner, scene, runtimes)
}

pub fn is_bed_owned(
    furn: &FurnitureInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
) -> bool {
    if !furn.kind.is_bed() {
        return false;
    }
    is_theft_for_owner(furn.owner_id, scene, runtimes)
}

pub fn is_bed_owned_with_rpg(
    furn: &FurnitureInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    rpg: &RpgState,
) -> bool {
    if !furn.kind.is_bed() {
        return false;
    }
    let eff_owner = resolve_effective_owner(furn.form_id, furn.owner_id, scene, rpg);
    is_theft_for_owner(eff_owner, scene, runtimes)
}

#[derive(Clone, Debug)]
pub enum TheftOutcome {
    /// Player was Hidden (or no living non-hostile witness within `550u`): silent theft, 0 infamy.
    Silent { item_name: String },
    /// A living non-hostile NPC within `550u` saw the theft while player wasn't Hidden!
    Witnessed {
        witness_idx: usize,
        witness_name: String,
        turned_hostile: bool,
    },
}

/// Ownership has already been resolved by the caller. The penalty is independent
/// of detection. Reputation changes require an explicit authored REPU operation.
fn record_theft(esm: &EsmIndex, rpg: &mut RpgState) {
    rpg.stolen_items_count = rpg.stolen_items_count.saturating_add(1);
    let delta = esm.gmst_float("fKarmaModStealing", 0.0);
    if delta != 0.0 {
        let karma = rpg.script_locals.entry((PLAYER_REF_ID, 0xFF20)).or_default();
        *karma = (*karma + delta).clamp(-1000.0, 1000.0);
    }
}

fn respond_to_crime(esm: &EsmIndex, rpg: &RpgState, actor: &ActorInstance, rt: &mut ActorRuntime) -> bool {
    use openbryo_formats::factions::{aggression_attacks, reaction_toward_player};
    let factions = crate::script::script_ref_factions(esm, rpg, actor.form_id, actor.base_id);
    let reaction = reaction_toward_player(
        &rpg.faction_runtime,
        Some(esm),
        &factions,
        &rpg.faction_runtime.player_factions(PLAYER_REF_ID),
        &rpg.pc_enemy_factions,
    );
    let aggression = rpg
        .world_snapshot
        .actors
        .get(&actor.form_id)
        .map(|a| a.aggression)
        .or_else(|| esm.actor_base_profile(actor.base_id).map(|p| p.aggression))
        .unwrap_or(0);
    if !aggression_attacks(aggression, reaction)
        || !rt.is_alive_active()
        || rpg.companions.is_companion(actor.form_id)
        || rpg.player_teammates.contains(&actor.form_id)
    {
        return false;
    }
    rt.hostile = true;
    rt.combat_target = Some(PLAYER_REF_ID);
    rt.state = ActorAiState::Chase;
    true
}

/// Each prospective witness must personally see the theft. A different NPC's
/// detection (or a hostile hearing a sound through a wall) cannot implicate them.
#[allow(clippy::too_many_arguments)]
pub fn commit_theft(
    esm: &EsmIndex,
    owner_id: Option<u32>,
    item_name: &str,
    player_crouching: bool,
    player_foot_pos: Vec3,
    player_eye_pos: Vec3,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> TheftOutcome {
    record_theft(esm, rpg);
    let witness = scene
        .actors
        .iter()
        .zip(runtimes.iter())
        .enumerate()
        .filter_map(|(i, (a, rt))| {
            let id = a.form_id;
            let distance = rt.pos.sub(player_foot_pos).length();
            if distance > WITNESS_ALERT_RADIUS
                || a.is_creature
                || rt.hostile
                || !rt.is_alive_active()
                || rt.unconscious_timer > 0.0
                || rt.knocked_state() != 0
                || rt.following_player
                || rpg.player_teammates.contains(&id)
                || rpg.companions.is_companion(id)
                || !rpg.is_ref_enabled(esm, id)
                || rpg.world_snapshot.actors.get(&id).is_some_and(|a| a.sleeping)
                || rpg.script_locals.get(&(id, 0xFF22)).is_some_and(|v| *v != 0.0)
            {
                return None;
            }
            let eye = rt.pos.add(Vec3::new(0.0, 0.0, (a.local_height * 0.82).max(40.0)));
            let delta = player_eye_pos.sub(eye);
            if scene
                .collider
                .raycast_distance(eye, delta.normalize_or_z(), (delta.length() - 1.0).max(0.0))
                .is_some()
            {
                return None;
            }
            if player_crouching
                && compute_stealth_state_full(
                    true,
                    player_foot_pos,
                    player_eye_pos,
                    rpg.skill(Skill::Sneak),
                    rpg.game_hour,
                    scene.is_interior,
                    false,
                    StealthMovementKind::Still,
                    rpg.equipped_armor_weight(esm),
                    &rpg.active_noise_events,
                    &rpg.gmst,
                    Some(esm),
                    std::slice::from_ref(a),
                    std::slice::from_ref(rt),
                    &scene.collider,
                ) == StealthState::Hidden
            {
                return None;
            }
            let owns = owner_id.is_some_and(|owner| {
                owner == id
                    || owner == a.base_id
                    || crate::script::script_ref_factions(esm, rpg, id, a.base_id)
                        .iter()
                        .any(|&(f, _)| f == owner)
            });
            Some((i, owns, distance))
        })
        .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.total_cmp(&b.2)));
    let Some((widx, owns, _)) = witness else {
        return TheftOutcome::Silent { item_name: item_name.to_string() };
    };
    let witness_name = scene.actors[widx].name.clone();
    let rt = &mut runtimes[widx];
    // Turn witness smoothly toward the thief (startle turn + gaze follow-through)!
    let desired_yaw = actor_facing_yaw_rad(
        player_foot_pos.x - rt.pos.x,
        player_foot_pos.y - rt.pos.y,
        scene.actors[widx].is_creature,
    );
    rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, 0.78);
    rt.update_aabb_public(&scene.actors[widx]);

    rpg.local_theft_count = rpg.local_theft_count.saturating_add(1);
    let turned_hostile = owns && respond_to_crime(esm, rpg, &scene.actors[widx], rt);
    TheftOutcome::Witnessed { witness_idx: widx, witness_name, turned_hostile }
}

// ============================================================================
// 4. Bed Sleeping & Wait Anywhere (`SleepWaitState`)
// ============================================================================

#[derive(Clone, Debug)]
pub struct SleepWaitState {
    pub is_sleep: bool,
    pub target_name: String,
    /// Selected duration in hours (`1..=24`).
    pub hours: u8,
    pub current_hour: f32,
}

impl SleepWaitState {
    pub fn new_sleep(bed_name: &str, current_hour: f32) -> Self {
        Self {
            is_sleep: true,
            target_name: bed_name.to_string(),
            hours: 8,
            current_hour,
        }
    }

    pub fn new_wait(location_name: &str, current_hour: f32) -> Self {
        Self {
            is_sleep: false,
            target_name: location_name.to_string(),
            hours: 4,
            current_hour,
        }
    }

    pub fn adjust_hours(&mut self, delta: i32) {
        let next = (self.hours as i32 + delta).clamp(1, 24);
        self.hours = next as u8;
    }

    pub fn target_hour(&self) -> f32 {
        (self.current_hour + self.hours as f32).rem_euclid(24.0)
    }
}

#[derive(Clone, Debug)]
pub struct SleepWaitOutcome {
    pub new_hour: f32,
    pub hp_restored: f32,
    pub radiant_packages_changed: usize,
    pub radiant_events: crate::radiant::RadiantTickEvents,
    pub hardcore_events: HardcoreTickEvents,
    pub toast_en: String,
    pub toast_zh: String,
}

/// Apply Sleep (bed) or Wait: advance `game_hour`, restore full HP/AP if sleeping,
/// advance Hardcore Mode `H2O`/`FOD`/`SLP` survival needs (bed sleep drops `SLP` & heals limbs),
/// and immediately refresh Radiant AI `PACK` day/night schedules.
#[allow(clippy::too_many_arguments)]
pub fn apply_sleep_or_wait(
    is_sleep: bool,
    hours: u8,
    current_hour: &mut f32,
    player_foot_pos: Vec3,
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    radiant: &mut RadiantAiState,
    runtimes: &mut [ActorRuntime],
) -> SleepWaitOutcome {
    let clamped_h = hours.clamp(1, 24);
    rpg.advance_world_clock(esm, current_hour, clamped_h as f32);
    let new_hour = *current_hour;

    let mut hp_restored = 0.0f32;
    if is_sleep {
        hp_restored = (rpg.max_hp - rpg.hp).max(0.0);
        rpg.hp = rpg.max_hp;
        rpg.ap = rpg.max_ap;
        if !rpg.is_hardcore {
            rpg.limb_conditions = [100.0; 6];
        }
    }

    let hardcore_events = advance_hardcore_needs(esm, rpg, clamped_h as f32, is_sleep, is_sleep);

    let (radiant_packages_changed, radiant_events) =
        radiant.refresh_after_time_skip(new_hour, player_foot_pos, scene, esm, rpg, runtimes);

    let (toast_en, toast_zh) = if is_sleep {
        (
            "You awaken feeling Well Rested.".to_string(),
            "精力充沛 — 已恢复全部生命值".to_string(),
        )
    } else {
        (
            format!("Waited {clamped_h} hour(s)."),
            format!("原地等待了 {clamped_h} 小时。"),
        )
    };

    SleepWaitOutcome {
        new_hour,
        hp_restored,
        radiant_packages_changed,
        radiant_events,
        hardcore_events,
        toast_en,
        toast_zh,
    }
}

// ============================================================================
// 5. Interactive World Radios (`ACTI`)
// ============================================================================

pub fn is_world_radio_on(act: &ActivatorInstance, rpg: &RpgState) -> bool {
    rpg.radio_states
        .get(&act.form_id)
        .copied()
        .unwrap_or(act.radio_starts_on)
}

pub fn toggle_world_radio(act: &ActivatorInstance, rpg: &mut RpgState) -> bool {
    let cur = is_world_radio_on(act, rpg);
    let next = !cur;
    rpg.radio_states.insert(act.form_id, next);
    next
}

// ============================================================================
// 6. Expressive NPC Speaking Motion Envelope
// ============================================================================

/// Conversational head-nod and upper-torso cadence offsets (radians) applied during active voice playback.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpeakingOffsets {
    pub head_pitch_rad: f32,
    pub head_yaw_rad: f32,
    pub spine_pitch_rad: f32,
}

/// Step one actor's speaking envelope & phase, returning bone rotation offsets in radians.
/// Ramps smoothly up while `is_speaking` and damps cleanly to zero when silent.
pub fn step_speaking_motion(
    is_speaking: bool,
    dt: f32,
    level: &mut f32,
    phase: &mut f32,
) -> SpeakingOffsets {
    let dt = dt.clamp(0.0, 0.1);
    if is_speaking {
        *level = (*level + dt * 6.0).min(1.0);
    } else {
        *level = (*level - dt * 4.5).max(0.0);
    }

    if *level <= 0.001 {
        return SpeakingOffsets::default();
    }

    *phase += dt;
    let p = *phase;
    let tau = std::f32::consts::TAU;
    // Expressive ~3.4–4.9 Hz conversational syllable-like head nod + gentle upper-body cadence.
    let nod_wave = (p * 3.4 * tau * 0.5).sin() * 0.65 + (p * 4.9 * tau * 0.5).sin() * 0.35;
    let yaw_wave = (p * 1.45 * tau * 0.5).sin();
    let spine_wave = (p * 1.85 * tau * 0.5).sin();

    SpeakingOffsets {
        head_pitch_rad: nod_wave * 6.5_f32.to_radians() * *level,
        head_yaw_rad: yaw_wave * 4.2_f32.to_radians() * *level,
        spine_pitch_rad: spine_wave * 2.5_f32.to_radians() * *level,
    }
}

/// Extended lip-sync-driven speaking offsets combining real `.lip` viseme/FaceFX curves with
/// subtle breathing and conversational head tilt (`head_roll_rad`).
#[derive(Clone, Copy, Debug, Default)]
pub struct LipSpeakingOffsets {
    pub head_pitch_rad: f32,
    pub head_yaw_rad: f32,
    pub head_roll_rad: f32,
    pub spine_pitch_rad: f32,
}

/// Compute expressive syllable-synced head nod/yaw/tilt and subtle shoulder/torso breathing
/// proportional to a live [`openbryo_formats::lip::LipPose`] (falling back smoothly to gentle
/// breathing when silent).
pub fn speaking_offsets_from_lip(
    pose: openbryo_formats::lip::LipPose,
    level: f32,
    phase: f32,
) -> LipSpeakingOffsets {
    let lv = level.clamp(0.0, 1.0);
    if lv <= 0.001 && !pose.active {
        return LipSpeakingOffsets::default();
    }
    let jaw = pose.jaw_open.clamp(0.0, 1.0);
    let brow = pose.brow_raise.clamp(0.0, 1.0);
    let tau = std::f32::consts::TAU;
    let breath = (phase * 0.35 * tau).sin();
    let emphasis = (jaw * 0.72 + brow * 0.28).clamp(0.0, 1.0);

    // Combine real FaceFX head pose channels (when non-zero in `.lip`) with syllable-synced emphasis.
    let pitch_deg = (emphasis - 0.22) * 8.5 + breath * 0.8 + pose.head_pitch.to_degrees() * 1.35;
    let yaw_deg = (phase * 0.65 * tau).sin() * (1.4 + emphasis * 3.6)
        + pose.head_yaw.to_degrees() * 1.5;
    let roll_deg = (phase * 0.42 * tau + 0.9).sin() * (0.9 + brow * 2.8)
        + pose.head_roll.to_degrees() * 1.5;
    let spine_deg = breath * 1.2 + emphasis * 2.1;

    let blend = lv.max(if pose.active { 0.85 } else { 0.0 });
    LipSpeakingOffsets {
        head_pitch_rad: (pitch_deg.clamp(-14.0, 14.0)).to_radians() * blend,
        head_yaw_rad: (yaw_deg.clamp(-12.0, 12.0)).to_radians() * blend,
        head_roll_rad: (roll_deg.clamp(-8.0, 8.0)).to_radians() * blend,
        spine_pitch_rad: (spine_deg.clamp(-5.0, 5.0)).to_radians() * blend,
    }
}

// ============================================================================
// 7. Generic Bethesda Pickpocket System (Steal + Reverse-Pickpocket Plant)
// ============================================================================

/// Active tab inside the Pickpocket overlay (`Steal` from NPC vs `Plant` into NPC).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PickpocketMode {
    #[default]
    Steal,
    Plant,
}

impl PickpocketMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Steal => Self::Plant,
            Self::Plant => Self::Steal,
        }
    }
}

/// One candidate item row shown in the Pickpocket overlay (`Steal` or `Plant`).
#[derive(Clone, Debug, PartialEq)]
pub struct PickpocketItemRow {
    pub form_id: u32,
    pub name: String,
    pub count: u32,
    pub weight: f32,
    pub value: u32,
    pub chance_pct: u8,
    pub is_live_explosive: bool,
}

/// Result of attempting to Steal or Reverse-Pickpocket (Plant) an item on a living NPC.
#[derive(Clone, Debug)]
pub enum PickpocketOutcome {
    SuccessSteal {
        item_id: u32,
        item_name: String,
        count: u32,
        xp_awarded: u32,
        level_up_toast: Option<String>,
    },
    SuccessPlant {
        item_id: u32,
        item_name: String,
        count: u32,
        planted_live_explosive: Option<PlacedExplosive>,
    },
    Caught {
        target_idx: usize,
        target_name: String,
        turned_hostile: bool,
    },
    BlockedAlreadyCaught {
        target_name: String,
    },
    BlockedQuestItem {
        item_name: String,
    },
    NothingToTransfer,
}

/// Returns `true` when `form_id` is a live explosive weapon (Dynamite, Grenade, Mine, C-4, Powder Charge)
/// eligible for iconic Fallout reverse-pickpocket detonation!
pub fn is_live_explosive_item(esm: &EsmIndex, form_id: u32) -> bool {
    if let Some(weap) = esm.weapons.get(&form_id) {
        if weap.is_explosive() {
            return true;
        }
        let low = weap.edid.to_ascii_lowercase();
        if low.contains("dynamite")
            || low.contains("grenade")
            || low.contains("mine")
            || low.contains("c4")
            || low.contains("powdercharge")
            || low.contains("timebomb")
        {
            return true;
        }
    }
    false
}

/// Deterministically seed & return a living NPC's persistent pocket inventory from real ESM
/// `NPC_` `CNTO` / `LVLI` records + caps + practical pocket items, stored in `rpg.actor_loot`
/// keyed by `actor.form_id` so stolen items stay gone across reloads & Save/Load!
pub fn ensure_npc_pickpocket_inventory<'a>(
    esm: &EsmIndex,
    rpg: &'a mut RpgState,
    actor: &ActorInstance,
) -> &'a mut Vec<InventoryItem> {
    rpg.actor_loot.entry(actor.form_id).or_insert_with(|| {
        fn push_item(items: &mut Vec<InventoryItem>, fid: u32, qty: u32) {
            if fid == 0 || qty == 0 {
                return;
            }
            if let Some(ex) = items.iter_mut().find(|it| it.form_id == fid) {
                ex.count = ex.count.saturating_add(qty);
            } else {
                items.push(InventoryItem::new(fid, qty));
            }
        }
        let mut items: Vec<InventoryItem> = Vec::new();

        // 1. Pre-resolved actor loot items (from ESM NPC_/CREA CNTO + LVLI at scene build time)
        for &(fid, qty) in &actor.loot_items {
            push_item(&mut items, fid, qty);
        }

        // 2. Also inspect raw ESM `NPC_` `item_counts` for any non-leveled pocket items / ammo / aid / keys
        if let Some(npc) = esm.npcs.get(&actor.base_id) {
            for &(raw_id, raw_cnt) in &npc.item_counts {
                let qty = raw_cnt.clamp(1, 25) as u32;
                let concrete = esm.resolve_leveled_item(raw_id, 3).unwrap_or(raw_id);
                // Keep real inventory items (ignore bare outfit/armor records already worn visually if too many)
                let is_valid = esm.weapons.contains_key(&concrete)
                    || esm.alchs.contains_key(&concrete)
                    || esm.ammos.contains_key(&concrete)
                    || esm.miscs.contains_key(&concrete)
                    || esm.armors.contains_key(&concrete);
                if is_valid && items.len() < 10 {
                    push_item(&mut items, concrete, qty);
                }
            }
        }

        // 3. Ensure every living humanoid carries deterministic pocket Caps (authentic wasteland pockets!)
        let caps_id = esm
            .find_misc_by_edid("Caps001")
            .map(|m| m.form_id)
            .unwrap_or(CAPS_FORM_ID);
        if !items.iter().any(|it| it.form_id == caps_id || it.form_id == CAPS_FORM_ID) {
            let level_bonus = esm
                .npcs
                .get(&actor.base_id)
                .map(|n| n.level.clamp(1, 30) as u32 * 3)
                .unwrap_or(9);
            let merchant_bonus = if actor.services != 0 { 25 } else { 0 };
            let seed_hash = (actor.form_id.wrapping_mul(2654435761) >> 24) % 15;
            push_item(&mut items, caps_id, 8 + level_bonus + merchant_bonus + seed_hash);
        }

        // 4. If NPC still has only 1 entry (just Caps), add one deterministic ESM consumable/ammo pocket fallback
        if items.len() < 2 {
            if let Some(stimpak) = esm.find_alch_by_edid("Stimpak") {
                push_item(&mut items, stimpak.form_id, 1);
            } else if let Some(first_alch) = esm.alchs.values().next() {
                push_item(&mut items, first_alch.form_id, 1);
            }
        }

        items
    })
}

/// Compute authentic Fallout: New Vegas pickpocket success chance (`5..=fPickPocketMaxChance`)
/// from `GMST` (`fPickPocket*`), player `Sneak`, target `Perception`, item weight/value/count,
/// and live `[HIDDEN]` vs `[DETECTED]` stealth state!
#[allow(clippy::too_many_arguments)]
pub fn compute_pickpocket_chance(
    gmst: &GmstRules,
    player_sneak: u8,
    target_perception: u8,
    item_weight: f32,
    item_value: u32,
    count: u32,
    stealth_state: StealthState,
    is_plant: bool,
) -> u8 {
    let actor_term =
        gmst.pickpocket_actor_skill_base + (player_sneak.min(100) as f32) * gmst.pickpocket_actor_skill_mult;
    let target_skill = (target_perception.clamp(1, 10) as f32) * 8.0;
    let target_term = target_skill * gmst.pickpocket_target_skill_mult;
    let qty_eff = count.max(1);
    let weight_pen = (item_weight.max(0.0) * (qty_eff.min(8) as f32)) * 4.5;
    let value_pen = ((item_value as f32) / 18.0).min(28.0);
    let amount_term = gmst.pickpocket_amount_mult * ((qty_eff.saturating_sub(1).min(20)) as f32);
    let stealth_mod = match stealth_state {
        StealthState::Hidden => 20.0,
        StealthState::Detected => -32.0,
        StealthState::Caution => -25.0,
        StealthState::Danger | StealthState::Standing => -45.0,
    };
    let plant_bonus = if is_plant { 5.0 } else { 0.0 };
    let max_chance = gmst.pickpocket_max_chance.clamp(50.0, 95.0);
    let raw = actor_term + target_term - weight_pen - value_pen + amount_term + stealth_mod + plant_bonus;
    raw.round().clamp(5.0, max_chance) as u8
}

/// Build the live pickpocket item list (with calculated `%` chance per item) for `Steal` or `Plant` mode.
pub fn build_pickpocket_rows(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    actor: &ActorInstance,
    mode: PickpocketMode,
    stealth_state: StealthState,
) -> Vec<PickpocketItemRow> {
    let target_per = actor_perception(Some(esm), actor);
    let sneak = rpg.skill(Skill::Sneak);
    let gmst = rpg.gmst;

    let raw_list: Vec<InventoryItem> = match mode {
        PickpocketMode::Steal => ensure_npc_pickpocket_inventory(esm, rpg, actor).clone(),
        PickpocketMode::Plant => rpg
            .inventory
            .iter()
            .filter(|it| it.count > 0 && !rpg.is_quest_item(it.form_id))
            .cloned()
            .collect(),
    };

    raw_list
        .into_iter()
        .filter(|it| it.count > 0)
        .map(|it| {
            let name = esm.item_display_name(it.form_id);
            let weight = esm.item_weight(it.form_id).max(0.0);
            let value = rpg.item_value_for(esm, it.form_id);
            let transfer_qty = if mode == PickpocketMode::Plant {
                1
            } else if it.form_id == CAPS_FORM_ID
                || esm.ammos.contains_key(&it.form_id)
                || weight <= 0.01
            {
                it.count
            } else {
                1
            };
            let chance_pct = compute_pickpocket_chance(
                &gmst,
                sneak,
                target_per,
                weight,
                value,
                transfer_qty,
                stealth_state,
                mode == PickpocketMode::Plant,
            );
            PickpocketItemRow {
                form_id: it.form_id,
                name,
                count: it.count,
                weight,
                value,
                chance_pct,
                is_live_explosive: mode == PickpocketMode::Plant
                    && is_live_explosive_item(esm, it.form_id),
            }
        })
        .collect()
}

fn next_pickpocket_roll(rpg: &mut RpgState, target_ref_id: u32, item_id: u32, forced_roll: Option<u8>) -> u8 {
    if let Some(r) = forced_roll {
        return r.clamp(1, 100);
    }
    rpg.advance_rng_epoch();
    rpg.random_percent_for(target_ref_id ^ item_id.rotate_left(16)) as u8 + 1
}

fn trigger_pickpocket_caught(
    esm: &EsmIndex,
    target_idx: usize,
    player_foot_pos: Vec3,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> PickpocketOutcome {
    let actor = &scene.actors[target_idx];
    let target_name = rpg.actor_display_name(actor).to_string();
    rpg.pickpocket_caught_refs.insert(actor.form_id);
    rpg.local_theft_count = rpg.local_theft_count.saturating_add(1);

    let rt = &mut runtimes[target_idx];
    let desired_yaw = actor_facing_yaw_rad(
        player_foot_pos.x - rt.pos.x,
        player_foot_pos.y - rt.pos.y,
        actor.is_creature,
    );
    rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, 0.78);
    rt.update_aabb_public(actor);

    rpg.push_noise_event(rt.pos, actor.form_id, 70.0, 3.0);
    let turned_hostile = respond_to_crime(esm, rpg, actor, rt);
    PickpocketOutcome::Caught {
        target_idx,
        target_name,
        turned_hostile,
    }
}

/// Attempt to steal item at `row_idx` from living NPC `target_idx`.
#[allow(clippy::too_many_arguments)]
pub fn attempt_pickpocket_steal(
    target_idx: usize,
    row_idx: usize,
    stealth_state: StealthState,
    player_foot_pos: Vec3,
    esm: &EsmIndex,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
    forced_roll: Option<u8>,
) -> PickpocketOutcome {
    let Some(actor) = scene.actors.get(target_idx) else {
        return PickpocketOutcome::NothingToTransfer;
    };
    let target_name = rpg.actor_display_name(actor).to_string();
    if rpg.pickpocket_caught_refs.contains(&actor.form_id) {
        return PickpocketOutcome::BlockedAlreadyCaught { target_name };
    }
    let rows = build_pickpocket_rows(esm, rpg, actor, PickpocketMode::Steal, stealth_state);
    let Some(row) = rows.get(row_idx) else {
        return PickpocketOutcome::NothingToTransfer;
    };
    if rpg.is_quest_item(row.form_id) {
        return PickpocketOutcome::BlockedQuestItem {
            item_name: row.name.clone(),
        };
    }

    let roll = next_pickpocket_roll(rpg, actor.form_id, row.form_id, forced_roll);
    if roll > row.chance_pct {
        return trigger_pickpocket_caught(esm, target_idx, player_foot_pos, scene, runtimes, rpg);
    }

    let transfer_qty = if row.form_id == CAPS_FORM_ID
        || esm.ammos.contains_key(&row.form_id)
        || row.weight <= 0.01
    {
        row.count
    } else {
        1
    };

    // Remove from persistent NPC inventory (`rpg.actor_loot`)
    let mut removed = false;
    if let Some(list) = rpg.actor_loot.get_mut(&actor.form_id) {
        if let Some(pos) = list.iter().position(|it| it.form_id == row.form_id) {
            if list[pos].count > transfer_qty {
                list[pos].count -= transfer_qty;
            } else {
                list.remove(pos);
            }
            removed = true;
        }
    }
    if !removed {
        return PickpocketOutcome::NothingToTransfer;
    }

    // Transfer silently to player (Caps -> `rpg.caps`, other items -> `rpg.inventory`)
    rpg.add_item(esm, row.form_id, transfer_qty);
    record_theft(esm, rpg);
    *rpg.pc_misc_stats.entry(16).or_insert(0) += 1; // FNV MiscStat 16: Pockets Picked

    let sneak = rpg.skill(Skill::Sneak) as u32;
    let xp_awarded = (5 + (row.value / 25).min(15) + (sneak / 20)).clamp(5, 25);
    let level_up_toast = rpg.award_xp(xp_awarded);

    PickpocketOutcome::SuccessSteal {
        item_id: row.form_id,
        item_name: row.name.clone(),
        count: transfer_qty,
        xp_awarded,
        level_up_toast,
    }
}

/// Attempt to reverse-pickpocket (plant) player item at `row_idx` into living NPC `target_idx`.
/// Planting a live explosive (Dynamite, Grenade, Mine, C-4) arms a delayed `3.0s` detonation on the NPC!
#[allow(clippy::too_many_arguments)]
pub fn attempt_pickpocket_plant(
    target_idx: usize,
    row_idx: usize,
    stealth_state: StealthState,
    player_foot_pos: Vec3,
    esm: &EsmIndex,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
    forced_roll: Option<u8>,
) -> PickpocketOutcome {
    let Some(actor) = scene.actors.get(target_idx) else {
        return PickpocketOutcome::NothingToTransfer;
    };
    let target_name = rpg.actor_display_name(actor).to_string();
    if rpg.pickpocket_caught_refs.contains(&actor.form_id) {
        return PickpocketOutcome::BlockedAlreadyCaught { target_name };
    }
    let rows = build_pickpocket_rows(esm, rpg, actor, PickpocketMode::Plant, stealth_state);
    let Some(row) = rows.get(row_idx) else {
        return PickpocketOutcome::NothingToTransfer;
    };
    if rpg.is_quest_item(row.form_id) {
        return PickpocketOutcome::BlockedQuestItem {
            item_name: row.name.clone(),
        };
    }

    let roll = next_pickpocket_roll(rpg, actor.form_id, row.form_id, forced_roll);
    if roll > row.chance_pct {
        return trigger_pickpocket_caught(esm, target_idx, player_foot_pos, scene, runtimes, rpg);
    }

    if !rpg.remove_item(row.form_id, 1) {
        return PickpocketOutcome::NothingToTransfer;
    }

    let planted_live_explosive = if row.is_live_explosive {
        let pos = runtimes
            .get(target_idx)
            .map(|rt| rt.world_aabb.center())
            .unwrap_or(actor.transform.translation);
        Some(PlacedExplosive::from_weapon_esm(
            esm,
            pos,
            PLAYER_REF_ID,
            row.form_id,
            Some(3.0),
            Some(actor.form_id),
        ))
    } else {
        let list = ensure_npc_pickpocket_inventory(esm, rpg, actor);
        if let Some(ex) = list.iter_mut().find(|it| it.form_id == row.form_id) {
            ex.count = ex.count.saturating_add(1);
        } else {
            list.push(InventoryItem::new(row.form_id, 1));
        }
        None
    };

    PickpocketOutcome::SuccessPlant {
        item_id: row.form_id,
        item_name: row.name.clone(),
        count: 1,
        planted_live_explosive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{NavMeshRecord, NavMeshTriangle};
    use openbryo_formats::math::{Aabb, Mat3, Transform};
    use crate::actors::ActorInstance;
    use crate::physics::SpatialCollider;
    use crate::scene::{CameraSpawn, DoorInstance, SceneStats};

    fn dummy_actor(fid: u32, bid: u32, name: &str, pos: Vec3) -> ActorInstance {
        let aabb = Aabb {
            min: Vec3::new(pos.x - 20.0, pos.y - 20.0, pos.z),
            max: Vec3::new(pos.x + 20.0, pos.y + 20.0, pos.z + 112.0),
        };
        ActorInstance {
            form_id: fid,
            base_id: bid,
            race_id: None,
            name: name.to_string(),
            edid: name.to_string(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 100.0,
            attack_damage: 8.0,
            dt: 0.0,
            has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform {
                translation: pos,
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 112.0),
            },
            local_height: 112.0,
            aabb,
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    }

    fn make_polish_scene(name: &str, actors: Vec<ActorInstance>) -> Scene {
        let nav = NavMeshRecord {
            form_id: 1,
            version: 11,
            cell_id: 1,
            vertices: vec![
                [0.0, 0.0, 0.0],
                [400.0, 0.0, 0.0],
                [400.0, 400.0, 0.0],
                [0.0, 400.0, 0.0],
            ],
            triangles: vec![
                NavMeshTriangle {
                    verts: [0, 1, 2],
                    neighbors: [0xFFFF, 0xFFFF, 1],
                    flags: 0,
                },
                NavMeshTriangle {
                    verts: [0, 2, 3],
                    neighbors: [0, 0xFFFF, 0xFFFF],
                    flags: 0,
                },
            ],
            external_conns: Vec::new(), door_portals: Vec::new()
        };
        Scene {
            name: name.to_string(),
            display_name: name.to_string(),
            cell_form_id: Some(1),
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: true,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.5; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.5; 3],
            fog_near: 100.0,
            fog_far: 2000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: vec![DoorInstance {
                form_id: 0x5001,
                name: "Wooden Door".into(),
                pos: Vec3::new(200.0, 10.0, 0.0),
                aabb: Aabb {
                    min: Vec3::new(180.0, 0.0, 0.0),
                    max: Vec3::new(220.0, 20.0, 120.0),
                },
                dest_door_ref_id: 0x5002,
                dest_pos: Vec3::ZERO,
                dest_rot: [0.0; 3],
                dest_target: None,
                dest_cell_name: "Goodsprings".into(),
                open_sound_path: None,
                lock: None,
                owner_id: None,
            }],
            actors,
            world_items: vec![WorldItemInstance {
                form_id: 0x6001,
                base_id: 0x6002,
                name: "Silenced .22 Pistol".into(),
                pos: Vec3::new(120.0, 120.0, 40.0),
                aabb: Aabb {
                    min: Vec3::new(115.0, 115.0, 35.0),
                    max: Vec3::new(125.0, 125.0, 45.0),
                },
                batches: Vec::new(),
                owner_id: Some(0x0010_4C78),
            }],
            containers: Vec::new(),
            activators: vec![ActivatorInstance {
                form_id: 0x7001,
                base_id: 0x7002,
                edid: "VintageRadioNVStartONCountry".into(),
                name: "Radio".into(),
                pos: Vec3::new(150.0, 150.0, 50.0),
                aabb: Aabb {
                    min: Vec3::new(140.0, 140.0, 40.0),
                    max: Vec3::new(160.0, 160.0, 60.0),
                },
                is_radio: true,
                radio_starts_on: true,
            }],
            terminals: Vec::new(),
            furniture: vec![
                FurnitureInstance {
                    form_id: 0x8001,
                    base_id: 0x8002,
                    edid: "Chair01F".into(),
                    name: "Chair".into(),
                    kind: FurnitureKind::Chair,
                    pos: Vec3::new(180.0, 180.0, 0.0),
                    rot_z: 1.5,
                    aabb: Aabb {
                        min: Vec3::new(160.0, 160.0, 0.0),
                        max: Vec3::new(200.0, 200.0, 48.0),
                    },
                    owner_id: None,
                    markers: Vec::new(),
                },
                FurnitureInstance {
                    form_id: 0x8003,
                    base_id: 0x8004,
                    edid: "NVbedtwin01".into(),
                    name: "Bed".into(),
                    kind: FurnitureKind::Bed,
                    pos: Vec3::new(300.0, 300.0, 0.0),
                    rot_z: 0.0,
                    aabb: Aabb {
                        min: Vec3::new(260.0, 260.0, 0.0),
                        max: Vec3::new(340.0, 340.0, 38.0),
                    },
                    owner_id: None,
                    markers: Vec::new(),
                },
            ],
            target_bottles: Vec::new(),
            navmeshes: vec![nav],
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(200.0, 200.0, PLAYER_STAND_EYE),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        }
    }

    #[test]
    fn local_map_builds_navmesh_polygons_perimeter_edges_doors_and_npcs() {
        let chet = dummy_actor(0x104C79, 0x104C78, "Chet", Vec3::new(220.0, 240.0, 0.0));
        let scene = make_polish_scene("GSGeneralStore", vec![chet]);
        let rpg = RpgState::default();
        let runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);

        let map = LocalMapData::build(
            &scene,
            Vec3::new(200.0, 200.0, 0.0),
            90.0,
            &runtimes,
            Some([200.0, 10.0]),
            Some(0),
        );
        assert_eq!(map.nav_tris.len(), 2);
        assert_eq!(map.border_edges.len(), 4, "2 triangles share 1 interior edge -> 4 outer perimeter walls");
        assert_eq!(map.doors.len(), 1);
        assert_eq!(map.doors[0].label_zh, "清泉镇");
        assert_eq!(map.npcs.len(), 1);
        assert_eq!(map.npcs[0].kind, LocalMapNpcKind::QuestTarget);
        assert_eq!(map.beds.len(), 1);
    }

    #[test]
    fn xown_stealing_hidden_vs_witnessed_and_ownership_only() {
        let chet = dummy_actor(0x104C79, 0x104C78, "Chet", Vec3::new(150.0, 150.0, 0.0));
        let store = make_polish_scene("GSGeneralStore", vec![chet.clone()]);
        let other_cell = make_polish_scene("AnyOtherInterior", vec![chet]);
        let mut rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&store.actors, &rpg);

        // Theft is decided by XOWN alone: the same owned item is theft in any cell, and an
        // unowned item is free in any cell (no cell-name exceptions).
        assert!(is_item_stealing(&store.world_items[0], &store, &runtimes));
        assert!(is_item_stealing(&other_cell.world_items[0], &other_cell, &runtimes));
        let mut unowned = other_cell.world_items[0].clone();
        unowned.owner_id = None;
        assert!(!is_item_stealing(&unowned, &other_cell, &runtimes));

        let mut esm = scheduled_store_esm();
        esm.gmst_by_name.insert("fkarmamodstealing".into(), openbryo_formats::esm::GmstValue::Float(-7.0));
        let mut store = store;
        let steal = |store: &Scene, rpg: &mut RpgState, rt: &mut [ActorRuntime], crouch| {
            commit_theft(
                &esm,
                store.world_items[0].owner_id,
                "Item",
                crouch,
                Vec3::new(120.0, 120.0, 0.0),
                Vec3::new(120.0, 120.0, PLAYER_STAND_EYE),
                store,
                rt,
                rpg,
            )
        };
        for n in 1..=2 {
            assert!(matches!(
                steal(&store, &mut rpg, &mut runtimes, false),
                TheftOutcome::Witnessed { witness_idx: 0, turned_hostile: false, .. }
            ));
            assert_eq!(rpg.script_locals[&(PLAYER_REF_ID, 0xFF20)], -7.0 * n as f32);
            assert!(!runtimes[0].hostile);
            assert!(rpg.reputations.is_empty());
        }
        runtimes[0].pos = Vec3::new(2000.0, 2000.0, 0.0);
        assert!(matches!(steal(&store, &mut rpg, &mut runtimes, true), TheftOutcome::Silent { .. }));
        runtimes[0].pos = Vec3::new(150.0, 150.0, 0.0);
        rpg.script_locals.insert((store.actors[0].form_id, 0xFF22), 1.0);
        assert!(matches!(steal(&store, &mut rpg, &mut runtimes, false), TheftOutcome::Silent { .. }));
        rpg.script_locals.remove(&(store.actors[0].form_id, 0xFF22));
        store.collider.add_triangle(
            Vec3::new(135.0, 0.0, 0.0),
            Vec3::new(135.0, 300.0, 0.0),
            Vec3::new(135.0, 150.0, 300.0),
        );
        assert!(matches!(steal(&store, &mut rpg, &mut runtimes, false), TheftOutcome::Silent { .. }));
        assert_eq!(rpg.local_theft_count, 2);
        assert_eq!(rpg.stolen_items_count, 5);
        assert_eq!(rpg.script_locals[&(PLAYER_REF_ID, 0xFF20)], -35.0);
        assert!(rpg.reputations.is_empty());
        // Only a real hostile reaction and sufficient AIDT aggression provoke an attack.
        store.collider = SpatialCollider::default();
        let npc = esm.npcs.get_mut(&store.actors[0].base_id).unwrap();
        npc.aggression = 1;
        npc.factions.push((91, 0));
        rpg.pc_enemy_factions.insert(91);
        let result = commit_theft(
            &esm,
            store.world_items[0].owner_id,
            "Item",
            false,
            Vec3::new(120.0, 120.0, 0.0),
            Vec3::new(120.0, 120.0, PLAYER_STAND_EYE),
            &store,
            &mut runtimes,
            &mut rpg,
        );
        assert!(matches!(result, TheftOutcome::Witnessed { turned_hostile: true, .. }));
        assert!(runtimes[0].hostile);
    }

    #[test]
    fn clinic_wakeup_chair_sit_radio_toggle_and_speaking_motion_work() {
        let doc = dummy_actor(0x104C0F, 0x104C0C, "Doc Mitchell", Vec3::new(260.0, 240.0, 0.0));
        let scene = make_polish_scene("GSDocMitchellHouse", vec![doc]);
        let mut player = PlayerController::spawn_grounded(
            Vec3::new(200.0, 200.0, 0.0),
            45.0,
            0.0,
            true,
            true,
            &scene.collider,
        );

        // 1. Clinic bed wake-up sequence: starts at +48 deg supine, blinks around 0.68s, stands at 2.4s
        let mut wake = WakeupPovState::from_stand_pose(&scene, &player);
        let s0 = wake.sample();
        assert!((s0.pitch_deg - 48.0).abs() < 0.1);
        assert!(s0.eyelid_alpha > 0.9);
        assert!(s0.eye_pos.z < player.eye_pos().z - 20.0);

        let s_blink = wake.tick(0.68);
        assert!(s_blink.eyelid_alpha > 0.70, "eyelid blink peak around 0.68s");

        let s_end = wake.tick(2.0);
        assert!(s_end.finished);
        assert!(s_end.pitch_deg.abs() < 0.2);
        assert!(s_end.eyelid_alpha < 0.01);

        // 2. Chair sitting lowers eye height & standing restores exact saved position
        let stand_eye_z = player.eye_pos().z;
        let chair = &scene.furniture[0];
        player.sit_on(chair.pos, chair.rot_z, chair.aabb);
        assert!(player.is_seated);
        assert!(player.eye_pos().z < stand_eye_z - 20.0);
        player.stand_up();
        assert!(!player.is_seated);
        assert!((player.eye_pos().z - stand_eye_z).abs() < 0.1);

        // 3. World radio toggle flips state cleanly
        let mut rpg = RpgState::default();
        let radio = &scene.activators[0];
        assert!(is_world_radio_on(radio, &rpg));
        assert!(!toggle_world_radio(radio, &mut rpg));
        assert!(toggle_world_radio(radio, &mut rpg));

        // 4. Expressive speaking motion ramps up while talking and damps smoothly to zero when silent
        let mut lvl = 0.0f32;
        let mut phase = 0.0f32;
        let mut peak_nod = 0.0f32;
        for _ in 0..20 {
            let off = step_speaking_motion(true, 0.05, &mut lvl, &mut phase);
            peak_nod = peak_nod.max(off.head_pitch_rad.abs());
        }
        assert!(lvl > 0.95);
        assert!(peak_nod > 0.04, "expected visible conversational head nod");
        for _ in 0..20 {
            let _ = step_speaking_motion(false, 0.05, &mut lvl, &mut phase);
        }
        assert!(lvl < 0.01, "speaking envelope should damp cleanly to zero when silent");
    }

    fn scheduled_store_esm() -> EsmIndex {
        use std::collections::HashMap;
        use openbryo_formats::esm::{
            NpcRecord, PackageRecord, PackageSchedule, PACK_TYPE_SANDBOX, PACK_TYPE_SLEEP,
        };

        let mut npcs = HashMap::new();
        npcs.insert(
            0x0010_4C78,
            NpcRecord {
                form_id: 0x0010_4C78,
                edid: "GSChet".into(),
                full_name: "Chet".into(),
                is_female: false,
                acbs_flags: 0,
                level: 5,
                base_health: 100,
                aggression: 0,
                services: 0,
                race_id: None,
                template_id: None,
                voice_type_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: vec![0x0016_8FAD, 0x0016_8FAC],
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        let mut packages = HashMap::new();
        packages.insert(
            0x0016_8FAD,
            PackageRecord {
                form_id: 0x0016_8FAD,
                edid: "GSChetSleep22x8".into(),
                flags: 0,
                package_type: PACK_TYPE_SLEEP,
                schedule: PackageSchedule {
                    month: -1,
                    day_of_week: -1,
                    date: 0,
                    hour: 22,
                    duration: 8,
                },
                location: None,
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        );
        packages.insert(
            0x0016_8FAC,
            PackageRecord {
                form_id: 0x0016_8FAC,
                edid: "GSChetStoreSandbox".into(),
                flags: 0,
                package_type: PACK_TYPE_SANDBOX,
                schedule: PackageSchedule {
                    month: -1,
                    day_of_week: -1,
                    date: 0,
                    hour: -1,
                    duration: 0,
                },
                location: None,
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        );
        let mut esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            npcs,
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
        .with_packages(packages);

        for (form_id, edid, value) in [(1, "GameHour", 10.0), (2, "GameDaysPassed", 1.0),
            (3, "GameYear", 2281.0), (4, "GameMonth", 11.0), (5, "GameDay", 31.0)] {
            esm.globals.insert(form_id, openbryo_formats::esm::GlobalRecord {
                form_id, edid: edid.into(), value, value_type: b'f',
            });
        }
        esm.packages.get_mut(&0x0016_8FAD).unwrap().schedule.day_of_week = 9; // M/W/F

        esm
    }

    #[test]
    fn sleep_wait_advances_hour_restores_hp_and_shifts_radiant_schedule() {
        use openbryo_formats::esm::{PACK_TYPE_SLEEP, PACK_TYPE_SANDBOX};
        let esm = scheduled_store_esm();
        let chet = dummy_actor(0x0010_4C79, 0x0010_4C78, "Chet", Vec3::new(100.0, 100.0, 0.0));
        let scene = make_polish_scene("GSGeneralStore", vec![chet]);
        let mut rpg = RpgState::default();
        rpg.hp = 42.0;
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut radiant = RadiantAiState::new(&scene, &esm);

        // Daytime 10:00 -> Chet runs GSChetStoreSandbox
        let mut hour = 10.0f32;
        let _ = radiant.step(0.05, hour, Vec3::new(200.0, 200.0, 0.0), true, None, &scene, &esm, &rpg, &mut runtimes);
        assert_eq!(
            radiant.actor_snapshot(0).unwrap().active_pack_edid,
            "GSChetStoreSandbox"
        );

        // Sleep 12 hours (10:00 -> 22:00) -> full HP restored + Chet shifts to GSChetSleep22x8!
        let out = apply_sleep_or_wait(
            true,
            12,
            &mut hour,
            Vec3::new(200.0, 200.0, 0.0),
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
        );
        assert!((hour - 22.0).abs() < 0.01);
        assert!((rpg.hp - rpg.max_hp).abs() < 0.01);
        assert!(out.hp_restored > 50.0);
        assert!(out.radiant_events.package_lifecycle.iter().any(|e|
            e.pack_id == 0x0016_8FAD && matches!(e.kind, crate::radiant::PackageLifecycleKind::Start)));
        assert_eq!(out.radiant_packages_changed, 1);
        assert_eq!(
            radiant.actor_snapshot(0).unwrap().active_pack_edid,
            "GSChetSleep22x8"
        );
        // Monday's overnight shift stays active early Tuesday. A 24h wait
        // changes its eligibility even though the displayed hour stays the same.
        for (hours, expected, days) in [(4, PACK_TYPE_SLEEP, 2.0), (24, PACK_TYPE_SANDBOX, 3.0)] {
            apply_sleep_or_wait(false, hours, &mut hour, Vec3::ZERO, &scene, &esm,
                &mut rpg, &mut radiant, &mut runtimes);
            assert_eq!((hour, rpg.game_hour, rpg.globals[&1]), (2.0, 2.0, 2.0));
            assert_eq!(rpg.globals[&2], days);
            assert_eq!(radiant.actor_snapshot(0).unwrap().active_pack_type, expected);
        }
        assert_eq!((rpg.globals[&3], rpg.globals[&4], rpg.globals[&5]), (2282.0, 0.0, 2.0));
        assert_eq!(rpg.total_game_hours, 40.0);
    }

    #[test]
    fn closed_collision_and_disabled_mesh_block_a_following_actor() {
        let esm = scheduled_store_esm();
        let mut rpg = RpgState::default();
        let mut scene =
            make_polish_scene("Doorway", vec![dummy_actor(90, 190, "Follower", Vec3::new(40.0, 100.0, 0.0))]);
        let door = scene.doors[0].form_id;
        scene.collider.add_triangle_tagged(
            Vec3::new(100.0, -100.0, 0.0),
            Vec3::new(100.0, 300.0, 0.0),
            Vec3::new(100.0, 100.0, 300.0),
            0,
            door,
        );
        rpg.player_teammates.insert(90);
        let mut rt = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let player = Vec3::new(390.0, 100.0, 0.0);
        for _ in 0..28 {
            ai.step(0.05, 12.0, player, true, None, &scene, &esm, &rpg, &mut rt);
        }
        assert!(rt[0].pos.x > 40.0 && rt[0].pos.x < 100.0);
        let blocked = rt[0].pos.x;
        scene.collider.set_ref_disabled(door, true);
        rpg.disabled_navmeshes.insert(scene.navmeshes[0].form_id);
        for _ in 0..12 {
            ai.step(0.05, 12.0, player, true, None, &scene, &esm, &rpg, &mut rt);
        }
        assert_eq!(rt[0].pos.x, blocked);
        rpg.disabled_navmeshes.clear();
        for _ in 0..20 {
            ai.step(0.05, 12.0, player, true, None, &scene, &esm, &rpg, &mut rt);
        }
        assert!(rt[0].pos.x > 100.0);
        assert_eq!(rt[0].pos.z, 0.0);
    }

    #[test]
    fn portal_resolves_follow_chains_before_first_tick_and_preserves_wait_orders() {
        use crate::portal::{
            record_companion_position, sync_reconciled_runtimes, transfer_followers_through_portal,
            ActorTemplateCache,
        };
        use openbryo_formats::esm::{PackageTarget, PACK_TYPE_ACCOMPANY};
        let mut esm = scheduled_store_esm();
        let mut rpg = RpgState::default();
        let actors =
            [12, 11, 10, 13, 14, 15].map(|id| dummy_actor(id, 100 + id, "Actor", Vec3::new(200.0, 200.0, 0.0)));
        let scene = make_polish_scene("Source", actors.into());
        let mut dest = make_polish_scene("Destination", vec![]);
        dest.cell_form_id = Some(2);
        for (id, target) in [(12, 11), (11, 10), (13, 0), (14, 10), (15, 999)] {
            let mut pack = esm.packages[&0x0016_8FAC].clone();
            pack.package_type = PACK_TYPE_ACCOMPANY;
            pack.form_id = id + 1000;
            pack.target = Some(PackageTarget { target_type: 0, target_id: target, count_or_dist: 0 });
            rpg.script_locals.insert((id, 0xFF10), pack.form_id as f32);
            esm.packages.insert(pack.form_id, pack);
        }
        rpg.player_teammates.extend([10, 14]);
        rpg.companions.recruit(&esm, 14, 114, false, "Actor", "Actor", 1, "Source", "", [0.0; 3], 100.0);
        rpg.companions.get_mut(14).unwrap().stance_wait = true;
        let mut rt = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        rt[4].pos = Vec3::new(60.0, 40.0, 0.0);
        rt[4].hp = 32.0;
        record_companion_position(&scene, &esm, &mut rpg, 4, &rt[4]);
        let foot = Vec3::new(200.0, 200.0, 0.0);
        let ids = transfer_followers_through_portal(
            &scene,
            &rt,
            &ai,
            &dest,
            foot,
            0.0,
            &esm,
            &mut rpg,
            &mut ActorTemplateCache::new(),
        );
        assert_eq!(ids, vec![10, 11, 12]);
        assert!(rpg.world_actors.get(10).unwrap().is_following_player);
        assert!(!rpg.world_actors.get(12).unwrap().is_following_player);
        assert_eq!(rpg.world_actors.get(12).unwrap().active_pack_id, Some(1012));
        for id in ids {
            let pos = Vec3::from_array(rpg.world_actors.get(id).unwrap().pos);
            assert!(pos.sub(foot).length() >= 44.0 && pos.z == 0.0);
        }
        assert_eq!(rpg.world_actors.get(14).unwrap().pos, [60.0, 40.0, 0.0]);
        sync_reconciled_runtimes(&scene, &rpg, &mut rt, &mut ai);
        assert!(!rt[4].following_player);
        assert_eq!(rt[4].hp, 32.0);
        let old = rt[5].pos;
        ai.step(0.1, 12.0, Vec3::ZERO, true, None, &scene, &esm, &rpg, &mut rt);
        assert_eq!(rt[5].pos.to_array(), old.to_array(), "missing target must not become player");
    }

    #[test]
    fn pocket_note_moves_once_only_on_success_and_stays_removed_on_reload() {
        use crate::save::SaveData;
        use openbryo_formats::esm::NoteRecord;

        let mut esm = scheduled_store_esm();
        let id = 0x8765;
        esm.notes.insert(id, NoteRecord { form_id: id, ..Default::default() });
        let mut npc = dummy_actor(51, 52, "Courier", Vec3::ZERO);
        npc.loot_items.push((id, 1));
        let scene = make_polish_scene("Shop", vec![npc]);
        let hidden = StealthState::Hidden;
        let rows = |s: &mut RpgState| build_pickpocket_rows(&esm, s, &scene.actors[0], PickpocketMode::Steal, hidden);
        let mut rpg = RpgState::default();
        let index = rows(&mut rpg).iter().position(|row| row.form_id == id).unwrap();
        let attempt = |s: &mut RpgState, roll| {
            let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, s);
            attempt_pickpocket_steal(0, index, hidden, Vec3::X, &esm, &scene, &mut actors, s, Some(roll))
        };
        let mut failed = rpg.clone();
        assert!(matches!(attempt(&mut failed, 100), PickpocketOutcome::Caught { .. }));
        assert!(!failed.has_note(&esm, id));
        assert_eq!(rows(&mut failed)[index].count, 1);
        assert!(matches!(attempt(&mut rpg, 1), PickpocketOutcome::SuccessSteal { item_id, count: 1, .. } if item_id == id));
        let save = SaveData::from_runtime("Shop", "World", [0.; 3], 0., 0., true, 12., &rpg);
        let mut rpg = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(&esm);
        assert_eq!(rpg.item_count(id), 1);
        assert!(rpg.has_note(&esm, id) && !rpg.notes.contains(&id));
        assert!(!rows(&mut rpg).iter().any(|row| row.form_id == id));
        assert!(rpg.remove_item(id, 1));
        assert!(!rpg.has_note(&esm, id));
    }

    #[test]
    fn stage1_dynamic_ownership_and_pickpocket_steal_plant_caught() {
        use std::collections::HashMap;
        use openbryo_formats::esm::{AlchRecord, MiscRecord, WeaponRecord};

        let mut miscs = HashMap::new();
        miscs.insert(
            CAPS_FORM_ID,
            MiscRecord {
                form_id: CAPS_FORM_ID,
                edid: "Caps001".into(),
                full_name: "Bottle Cap".into(),
                model: None,
                weight: 0.0,
                value: 1,
            },
        );
        let mut alchs = HashMap::new();
        alchs.insert(
            0x0001_5169,
            AlchRecord {
                form_id: 0x0001_5169,
                edid: "Stimpak".into(),
                full_name: "Stimpak".into(),
                model: None,
                weight: 0.0,
                value: 25,
                heal_hp: 36.0,
                rad_delta: 0.0,
                enit_flags: 0,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        let mut weapons = HashMap::new();
        weapons.insert(
            0x0010_8899,
            WeaponRecord {
                form_id: 0x0010_8899,
                edid: "WeapDynamite".into(),
                full_name: "Dynamite".into(),
                model: None,
                ammo_id: None,
                value: 20,
                health: 50,
                weight: 0.5,
                base_damage: 85,
                clip_size: 1,
                anim_type: 10, // Explosive thrown
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.5,
                spread: 1.0,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 0,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        let esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            weapons,
            alchs,
            HashMap::new(),
            miscs,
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
        );

        let mut chet = dummy_actor(0x0010_4C79, 0x0010_4C78, "Chet", Vec3::new(160.0, 160.0, 0.0));
        chet.loot_items = vec![(0x0001_5169, 2), (CAPS_FORM_ID, 25)];
        let store = make_polish_scene("GSGeneralStore", vec![chet]);
        let mut rpg = RpgState::default();
        rpg.skill_points_spent[Skill::Sneak.index()] = 60;
        let mut rts = ActorRuntime::from_scene_actors(&store.actors, &rpg);

        // 1. Dynamic ClearOwnership / SetOwnership overrides XOWN stealing check
        assert!(is_item_stealing_with_rpg(&store.world_items[0], &store, &rts, &rpg));
        rpg.ref_ownership_overrides
            .insert(store.world_items[0].form_id, None);
        assert!(!is_item_stealing_with_rpg(&store.world_items[0], &store, &rts, &rpg));
        rpg.ref_ownership_overrides
            .insert(store.world_items[0].form_id, Some(0x0010_4C78));
        assert!(is_item_stealing_with_rpg(&store.world_items[0], &store, &rts, &rpg));

        // 2. Pickpocket chance math: Hidden >> Detected
        let c_hid = compute_pickpocket_chance(&rpg.gmst, 80, 5, 0.5, 25, 1, StealthState::Hidden, false);
        let c_det = compute_pickpocket_chance(&rpg.gmst, 80, 5, 0.5, 25, 1, StealthState::Detected, false);
        assert!(c_hid > c_det + 25);

        // 3. Steal success transfers item + awards Sneak XP + stays removed
        let xp0 = rpg.xp;
        let res = attempt_pickpocket_steal(
            0,
            0,
            StealthState::Hidden,
            Vec3::new(120.0, 120.0, 0.0),
            &esm,
            &store,
            &mut rts,
            &mut rpg,
            Some(5),
        );
        assert!(matches!(res, PickpocketOutcome::SuccessSteal { .. }));
        assert!(rpg.xp > xp0);
        assert_eq!(rpg.item_count(0x0001_5169), 2);

        // 4. Reverse-pickpocket live Dynamite arms delayed PlacedExplosive
        rpg.add_item(&esm, 0x0010_8899, 1);
        let plant_rows = build_pickpocket_rows(&esm, &mut rpg, &store.actors[0], PickpocketMode::Plant, StealthState::Hidden);
        let d_idx = plant_rows
            .iter()
            .position(|r| r.form_id == 0x0010_8899 && r.is_live_explosive)
            .expect("live dynamite plant row");
        let pres = attempt_pickpocket_plant(
            0,
            d_idx,
            StealthState::Hidden,
            Vec3::new(120.0, 120.0, 0.0),
            &esm,
            &store,
            &mut rts,
            &mut rpg,
            Some(5),
        );
        match pres {
            PickpocketOutcome::SuccessPlant {
                planted_live_explosive: Some(ex),
                ..
            } => {
                assert_eq!(ex.attached_actor_ref_id, Some(0x0010_4C79));
                assert!(ex.fuse_remaining.unwrap_or(0.0) > 0.0);
            }
            other => panic!("expected live explosive plant, got {other:?}"),
        }

        // 5. Caught pickpocketing records pickpocket_caught_refs & blocks retry
        let cres = attempt_pickpocket_steal(
            0,
            0,
            StealthState::Detected,
            Vec3::new(120.0, 120.0, 0.0),
            &esm,
            &store,
            &mut rts,
            &mut rpg,
            Some(99),
        );
        assert!(matches!(cres, PickpocketOutcome::Caught { .. }));
        assert!(rpg.pickpocket_caught_refs.contains(&0x0010_4C79));
        let retry = attempt_pickpocket_steal(
            0,
            0,
            StealthState::Hidden,
            Vec3::new(120.0, 120.0, 0.0),
            &esm,
            &store,
            &mut rts,
            &mut rpg,
            Some(1),
        );
        assert!(matches!(retry, PickpocketOutcome::BlockedAlreadyCaught { .. }));
    }
}
