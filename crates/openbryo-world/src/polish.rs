//! Authentic Fallout: New Vegas experience systems (PR #14):
//! - Iconic Doc Mitchell clinic bed wake-up POV sequence (`ClinicWakeupState`)
//! - Real data-driven Pip-Boy Local Map (`LocalMapData` from `NAVM` + `STAT` footprints + `XTEL` doors + NPCs)
//! - Authentic `XOWN` ownership, crimson Stealing, and living witness detection + Goodsprings `REPU` infamy
//! - `FURN` Chair sitting & Bed sleeping / Wait anywhere advancing time & Radiant AI `PACK` schedules
//! - Interactive world tabletop Radios (`ACTI` toggle state)
//! - Expressive NPC speaking head-nod & conversational upper-body rhythm (`step_speaking_motion`)

use openbryo_formats::esm::{EsmIndex, FurnitureKind};
use openbryo_formats::math::Vec3;

use crate::director::{ReputationBannerEvent, REPU_GOODSPRINGS_ID};
use crate::physics::{PlayerController, PLAYER_STAND_EYE};
use crate::radiant::{actor_facing_yaw_rad, RadiantAiState};
use crate::rpg::{
    compute_stealth_state, ActorAiState, ActorRuntime, RpgState, Skill, StealthState,
};
use crate::scene::{ActivatorInstance, ContainerInstance, FurnitureInstance, Scene, WorldItemInstance};
use crate::script::PLAYER_REF_ID;

pub const PLAYER_BASE_ID: u32 = 0x0000_0007;
pub const WITNESS_ALERT_RADIUS: f32 = 550.0;

// ============================================================================
// 1. Doc Mitchell Clinic Bed Wake-Up POV Sequence (~2.4s)
// ============================================================================

/// Camera & eyelid state snapshot produced by [`ClinicWakeupState::sample`].
#[derive(Clone, Copy, Debug)]
pub struct ClinicWakeupSample {
    pub eye_pos: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    /// Warm dark eyelid vignette strength (`0.0` = fully open, `1.0` = closed).
    pub eyelid_alpha: f32,
    pub finished: bool,
}

/// Iconic Fallout: New Vegas clinic bed wake-up sequence (`~2.4s`):
/// 1. `0.00s..0.50s`: Eyelids part open lying supine on the clinic bed (`pitch ≈ +48°`, low bed eye height)
///    looking up at the ceiling fan above Doc Mitchell's bed.
/// 2. `0.50s..0.90s`: Brief groggy blink (`0.68s` closes eyelids briefly, opens crisp by `0.90s`).
/// 3. `0.90s..2.40s`: Smooth rise & pitch-down from supine (`+48°`) to standing bedside height (`~0°`)
///    facing Doc Mitchell before handing full control to the player.
#[derive(Clone, Copy, Debug)]
pub struct ClinicWakeupState {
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

impl ClinicWakeupState {
    pub const DURATION_SECS: f32 = 2.40;
    pub const SUPINE_PITCH_DEG: f32 = 48.0;

    /// Build the clinic bed wake-up sequence anchored to Doc Mitchell's clinic bed (`NVbedtwin01`)
    /// and standing bedside position facing Doc Mitchell.
    pub fn for_clinic_scene(scene: &Scene, stand_player: &PlayerController) -> Self {
        let stand_foot = stand_player.foot_pos;
        let stand_yaw = stand_player.yaw_deg;
        let stand_pitch = stand_player.pitch_deg;

        // Locate the clinic twin bed nearest Doc Mitchell (around (2281.6, 2377.6, 7392.0)).
        let doc_pos = scene
            .actors
            .iter()
            .find(|a| crate::identity::is_doc_mitchell(&a.edid, a.base_id, &a.name))
            .map(|a| a.transform.translation)
            .unwrap_or(stand_foot);

        let bed_pos = scene
            .furniture
            .iter()
            .filter(|f| f.kind == FurnitureKind::Bed)
            .min_by(|a, b| {
                let da = (a.pos.x - doc_pos.x).hypot(a.pos.y - doc_pos.y);
                let db = (b.pos.x - doc_pos.x).hypot(b.pos.y - doc_pos.y);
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
            // Lie supine near the pillow side looking toward the ceiling fan & Doc Mitchell.
            let dx = doc_pos.x - bp.x;
            let dy = doc_pos.y - bp.y;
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

        // Slight natural head offset while lying on pillow, slewing cleanly into Doc Mitchell's gaze.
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

    pub fn tick(&mut self, dt: f32) -> ClinicWakeupSample {
        if !self.finished {
            self.elapsed = (self.elapsed + dt.max(0.0)).min(self.duration);
            if self.elapsed >= self.duration {
                self.finished = true;
            }
        }
        self.sample()
    }

    pub fn sample(&self) -> ClinicWakeupSample {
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

        ClinicWakeupSample {
            eye_pos,
            yaw_deg,
            pitch_deg,
            eyelid_alpha,
            finished: self.finished,
        }
    }

    /// Apply current wake-up pose cleanly onto `player` (keeping `foot_pos` synced on finish).
    pub fn apply_to_player(&self, player: &mut PlayerController) -> ClinicWakeupSample {
        let s = self.sample();
        player.yaw_deg = s.yaw_deg;
        player.pitch_deg = s.pitch_deg;
        if s.finished {
            player.foot_pos = self.stand_foot_pos;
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
    let raw_dest = door.dest_cell_name.trim();
    let has_localized = crate::identity::has_non_ascii(raw_dest);
    let (en, zh_fallback) = if crate::identity::door_targets_saloon(door) {
        ("Prospector Saloon".to_string(), "探矿者酒馆".to_string())
    } else if crate::identity::door_targets_general_store(door) {
        ("General Store".to_string(), "杂货店".to_string())
    } else if crate::identity::door_targets_gas_station(door) {
        ("Gas Station".to_string(), "加油站".to_string())
    } else if crate::identity::door_targets_doc_house(door) {
        ("Doc's Clinic".to_string(), "米切尔诊所".to_string())
    } else if crate::identity::door_targets_schoolhouse(door) {
        ("Schoolhouse".to_string(), "清泉小学".to_string())
    } else if crate::identity::door_targets_victor_shack(door) {
        ("Victor's Shack".to_string(), "维克多小屋".to_string())
    } else if crate::identity::door_targets_exterior(door) {
        ("Goodsprings".to_string(), "清泉镇".to_string())
    } else {
        return short_door_labels(&door.dest_cell_name, &door.name);
    };
    let zh = if has_localized {
        raw_dest.to_string()
    } else {
        zh_fallback
    };
    (en, zh)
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
/// Enforces authentic FNV exceptions:
/// - `GSDocMitchellHouse` items/containers are free to take (Doc Mitchell invites the Courier).
/// - Items owned by the player or by an already-defeated (dead) NPC are free to take.
pub fn is_theft_for_owner(
    owner_id: Option<u32>,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    allow_doc_clinic_free: bool,
) -> bool {
    let Some(oid) = owner_id else {
        return false;
    };
    if oid == 0 || oid == PLAYER_REF_ID || oid == PLAYER_BASE_ID {
        return false;
    }
    if allow_doc_clinic_free && scene.name.eq_ignore_ascii_case("GSDocMitchellHouse") {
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

pub fn is_item_stealing(item: &WorldItemInstance, scene: &Scene, runtimes: &[ActorRuntime]) -> bool {
    is_theft_for_owner(item.owner_id, scene, runtimes, true)
}

pub fn is_container_stealing(
    cont: &ContainerInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
) -> bool {
    is_theft_for_owner(cont.owner_id, scene, runtimes, true)
}

pub fn is_bed_owned(
    furn: &FurnitureInstance,
    scene: &Scene,
    runtimes: &[ActorRuntime],
) -> bool {
    if !furn.kind.is_bed() {
        return false;
    }
    is_theft_for_owner(furn.owner_id, scene, runtimes, false)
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
        rep_banner: ReputationBannerEvent,
        bark_en: &'static str,
        bark_zh: &'static str,
    },
}

/// Resolve a theft event when the Courier steals an owned loose item or container item.
#[allow(clippy::too_many_arguments)]
pub fn commit_theft(
    item_name: &str,
    player_crouching: bool,
    player_foot_pos: Vec3,
    player_eye_pos: Vec3,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> TheftOutcome {
    let stealth = compute_stealth_state(
        player_crouching,
        player_foot_pos,
        player_eye_pos,
        rpg.skill(Skill::Sneak),
        &scene.actors,
        runtimes,
        &scene.collider,
    );

    // Find nearest living non-hostile humanoid witness within 550u.
    let nearest_witness = scene
        .actors
        .iter()
        .zip(runtimes.iter())
        .enumerate()
        .filter(|(_, (a, rt))| !a.is_creature && rt.is_alive_active() && !rt.hostile)
        .filter_map(|(i, (_, rt))| {
            let d = (rt.pos.x - player_foot_pos.x).hypot(rt.pos.y - player_foot_pos.y);
            if d <= WITNESS_ALERT_RADIUS {
                Some((i, d))
            } else {
                None
            }
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i);

    if stealth == StealthState::Hidden || nearest_witness.is_none() {
        return TheftOutcome::Silent {
            item_name: item_name.to_string(),
        };
    }

    let widx = nearest_witness.unwrap();
    let witness_name = scene.actors[widx].name.clone();
    let rt = &mut runtimes[widx];
    // Turn witness cleanly toward the thief!
    rt.yaw_rad = actor_facing_yaw_rad(
        player_foot_pos.x - rt.pos.x,
        player_foot_pos.y - rt.pos.y,
        scene.actors[widx].is_creature,
    );
    rt.update_aabb_public(&scene.actors[widx]);

    rpg.local_theft_count = rpg.local_theft_count.saturating_add(1);
    let rep_banner = rpg.apply_reputation_simple(REPU_GOODSPRINGS_ID, false, 4.0);
    let turned_hostile = rpg.local_theft_count >= 2;
    if turned_hostile {
        rt.hostile = true;
        rt.state = ActorAiState::Chase;
    }

    let (bark_en, bark_zh) = if turned_hostile {
        (
            "That's it — thief! You're going down!",
            "够了——小偷！别想跑！",
        )
    } else {
        (
            "Hey! Put that back — stop thief!",
            "嘿！把东西放回去——抓小偷！",
        )
    };

    TheftOutcome::Witnessed {
        witness_idx: widx,
        witness_name,
        turned_hostile,
        rep_banner,
        bark_en,
        bark_zh,
    }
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
    pub toast_en: String,
    pub toast_zh: String,
}

/// Apply Sleep (bed) or Wait: advance `game_hour`, restore full HP/AP if sleeping,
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
    let new_hour = (*current_hour + clamped_h as f32).rem_euclid(24.0);
    *current_hour = new_hour;

    let mut hp_restored = 0.0f32;
    if is_sleep {
        hp_restored = (rpg.max_hp - rpg.hp).max(0.0);
        rpg.hp = rpg.max_hp;
        rpg.ap = rpg.max_ap;
        rpg.limb_conditions = [100.0; 6];
    }

    let radiant_packages_changed =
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

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{NavMeshRecord, NavMeshTriangle};
    use openbryo_formats::math::{Aabb, Mat3, Transform};
    use crate::actors::{ActorInstance, ActorRaidRole, FactionGroup};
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
            hostile_by_default: false,
            faction: FactionGroup::Neutral,
            has_ranged_weapon: false,
            raid_role: ActorRaidRole::Normal,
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
            external_conns: Vec::new(),
        };
        Scene {
            name: name.to_string(),
            display_name: name.to_string(),
            cell_form_id: Some(1),
            cell_owner_id: None,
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
                },
            ],
            target_bottles: Vec::new(),
            navmeshes: vec![nav],
            markers: Vec::new(),
            triggers: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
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
    fn xown_stealing_hidden_vs_witnessed_and_clinic_exception() {
        let chet = dummy_actor(0x104C79, 0x104C78, "Chet", Vec3::new(150.0, 150.0, 0.0));
        let store = make_polish_scene("GSGeneralStore", vec![chet.clone()]);
        let clinic = make_polish_scene("GSDocMitchellHouse", vec![chet]);
        let mut rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&store.actors, &rpg);

        // Owned store item triggers theft; Doc Mitchell's clinic items remain permitted
        assert!(is_item_stealing(&store.world_items[0], &store, &runtimes));
        assert!(!is_item_stealing(&clinic.world_items[0], &clinic, &runtimes));

        // 1. Stealing while standing right beside Chet (detected) -> witnessed + Goodsprings infamy +4
        let out1 = commit_theft(
            "Silenced .22 Pistol",
            false,
            Vec3::new(120.0, 120.0, 0.0),
            Vec3::new(120.0, 120.0, PLAYER_STAND_EYE),
            &store,
            &mut runtimes,
            &mut rpg,
        );
        match out1 {
            TheftOutcome::Witnessed { turned_hostile, .. } => {
                assert!(!turned_hostile, "first theft warns rather than immediate hostility");
            }
            _ => panic!("expected witnessed theft next to Chet"),
        }
        let (_, infamy1) = rpg.reputations.get(&REPU_GOODSPRINGS_ID).copied().unwrap_or((0.0, 0.0));
        assert!((infamy1 - 4.0).abs() < 0.01);

        // 2. Repeated witnessed theft (>= 2) turns witness hostile!
        let out2 = commit_theft(
            "Silenced .22 Pistol",
            false,
            Vec3::new(120.0, 120.0, 0.0),
            Vec3::new(120.0, 120.0, PLAYER_STAND_EYE),
            &store,
            &mut runtimes,
            &mut rpg,
        );
        match out2 {
            TheftOutcome::Witnessed { turned_hostile, .. } => assert!(turned_hostile),
            _ => panic!("expected second witnessed theft to turn witness hostile"),
        }
        assert!(runtimes[0].hostile);

        // 3. Stealing when witness is far away (> 550u) -> Silent with zero additional infamy
        runtimes[0].hostile = false;
        runtimes[0].pos = Vec3::new(2000.0, 2000.0, 0.0);
        let (_, infamy_before) = rpg.reputations.get(&REPU_GOODSPRINGS_ID).copied().unwrap_or((0.0, 0.0));
        let out3 = commit_theft(
            "Silenced .22 Pistol",
            true,
            Vec3::new(120.0, 120.0, 0.0),
            Vec3::new(120.0, 120.0, 64.0),
            &store,
            &mut runtimes,
            &mut rpg,
        );
        assert!(matches!(out3, TheftOutcome::Silent { .. }));
        let (_, infamy_after) = rpg.reputations.get(&REPU_GOODSPRINGS_ID).copied().unwrap_or((0.0, 0.0));
        assert_eq!(infamy_before, infamy_after);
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
        let mut wake = ClinicWakeupState::for_clinic_scene(&scene, &player);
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

    #[test]
    fn sleep_wait_advances_hour_restores_hp_and_shifts_radiant_schedule() {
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
                combat_style_id: None,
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
        let esm = EsmIndex::from_parts(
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
        assert_eq!(out.radiant_packages_changed, 1);
        assert_eq!(
            radiant.actor_snapshot(0).unwrap().active_pack_edid,
            "GSChetSleep22x8"
        );
    }
}
