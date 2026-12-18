//! Generic Bethesda Radiant AI (`PACK`) runtime powered by `NAVM` A* pathfinding,
//! `XLKR`/`XPRD` patrol circuits, `FURN` sandbox lounging, Doc Mitchell clinic escort flow,
//! head/body tracking, and ambient `HELLO` voice barks.

use std::collections::{HashMap, HashSet};

use openbryo_formats::esm::{
    eval_condition, strip_dialogue_stage_tags, EsmIndex, PackageRecord, PACK_TYPE_ACCOMPANY,
    PACK_TYPE_AMBUSH, PACK_TYPE_DIALOGUE, PACK_TYPE_EAT, PACK_TYPE_ESCORT,
    PACK_TYPE_FLEE_NOT_COMBAT, PACK_TYPE_FOLLOW, PACK_TYPE_GUARD, PACK_TYPE_PATROL,
    PACK_TYPE_SANDBOX, PACK_TYPE_SLEEP, PACK_TYPE_TRAVEL, PACK_TYPE_USE_ITEM_AT, PACK_TYPE_WANDER,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::navmesh::NavMeshGraph;
use crate::physics::SpatialCollider;
use crate::rpg::{
    ActorAiState, ActorRuntime, RpgState, DOC_CLINIC_STAGE_COMPLETE,
    DOC_CLINIC_STAGE_TO_FRONT_DOOR, DOC_CLINIC_STAGE_TO_TESTER,
};
use crate::scene::{Scene, SceneMarker};

/// Real `FalloutNV.esm` clinic escort marker FormIDs inside `GSDocMitchellHouse`.
const DOC_MARKER_BEDSIDE: u32 = 0x0010_7235;
const DOC_MARKER_VIGOR_TESTER: u32 = 0x0010_4C0E;
const DOC_MARKER_LIVING_ROOM: u32 = 0x0010_55B7;
const DOC_MARKER_FRONT_DOOR: u32 = 0x0010_5BCF;

/// Real `FalloutNV.esm` `PACK` FormIDs for Doc Mitchell's clinic escort stages.
const DOC_PACK_BEDSIDE: u32 = 0x0010_7235; // VCG01DocMitchellBedsideStandingPackage ref fallback
const DOC_PACK_TO_TESTER_EDID: &str = "VCG01DocMitchellTravelToPlayerAtTester";
const DOC_PACK_TO_EXAM_EDID: &str = "VCG01DocMitchellTravelToExamSpot";
const DOC_PACK_TO_EXIT_EDID: &str = "VCG01DocMitchellTravelToExit";
const DOC_PACK_SANDBOX_EDID: &str = "VCG01DocMitchellSandbox";

/// Compute actor `yaw_rad` so that an actor faces world direction `(dx, dy)`.
/// Matches `compute_dialogue_camera_target`: creatures face local `+Y` (`dx.atan2(dy)`),
/// while humanoid skeletons face local `-X` (`dy.atan2(-dx)` under `Mat3::from_refr_euler`).
#[inline]
pub fn actor_facing_yaw_rad(dx: f32, dy: f32, is_creature: bool) -> f32 {
    if dx * dx + dy * dy < 1e-6 {
        0.0
    } else if is_creature {
        dx.atan2(dy)
    } else {
        dy.atan2(-dx)
    }
}

/// Smoothly rotate `current` yaw toward `target` yaw by at most `max_delta` radians.
#[inline]
pub fn slerp_yaw_rad(current: f32, target: f32, max_delta: f32) -> f32 {
    let mut diff = (target - current) % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    if diff.abs() <= max_delta {
        target
    } else {
        current + diff.signum() * max_delta
    }
}

/// Data-driven phases for Doc Mitchell's authentic clinic escort inside `GSDocMitchellHouse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DocClinicPhase {
    Bedside = 0,
    ToVigorTester = 1,
    ToLivingRoom = 2,
    ToFrontDoor = 3,
    Sandbox = 4,
}

/// Ambient `HELLO` voice bark emitted when the player approaches a friendly NPC.
#[derive(Clone, Debug)]
pub struct AmbientBarkEvent {
    pub actor_idx: usize,
    pub actor_form_id: u32,
    pub speaker_name: String,
    pub voice_type_edid: Option<String>,
    pub info_id: u32,
    pub response_num: u8,
    pub text: String,
    pub voice_hint: Option<String>,
}

/// Escort dialogue cue emitted by Doc Mitchell when leading the Courier through the clinic
/// or pausing to call out when the player lags behind.
#[derive(Clone, Debug)]
pub struct EscortCueEvent {
    pub actor_idx: usize,
    pub speaker_name: String,
    pub text_en: &'static str,
    pub text_zh: &'static str,
}

/// Output events emitted from a single `RadiantAiState::step` call.
#[derive(Clone, Debug, Default)]
pub struct RadiantTickEvents {
    pub barks: Vec<AmbientBarkEvent>,
    pub escort_cues: Vec<EscortCueEvent>,
}

/// Diagnostic snapshot for one actor's Radiant AI state (used by debug overlays & E2E tests).
#[derive(Clone, Debug)]
pub struct RadiantActorSnapshot {
    pub active_pack_id: Option<u32>,
    pub active_pack_edid: String,
    pub active_pack_type: u8,
    pub waypoints_remaining: usize,
    pub is_seated: bool,
    pub total_distance_moved: f32,
    pub waiting_for_player: bool,
}

#[derive(Clone, Debug)]
struct RadiantActorState {
    override_pack_id: Option<u32>,
    active_pack_id: Option<u32>,
    active_pack_edid: String,
    active_pack_type: u8,
    path: Vec<Vec3>,
    path_idx: usize,
    goal_pos: Option<Vec3>,
    repath_timer: f32,
    pause_timer: f32,
    stuck_timer: f32,
    last_progress_pos: Vec3,
    patrol_chain: Vec<usize>,
    patrol_cursor: usize,
    patrol_seed_ref: Option<u32>,
    claimed_furniture_idx: Option<usize>,
    is_seated: bool,
    waiting_for_player: bool,
    bark_cooldown: f32,
    was_near_player: bool,
    forcegreet_done: bool,
    rng_state: u64,
    total_distance_moved: f32,
}

impl RadiantActorState {
    fn new(idx: usize, form_id: u32, initial_pos: Vec3) -> Self {
        // Stagger initial sandbox pause across 0.35s .. 2.0s so townsfolk start living promptly.
        let stagger = 0.35 + ((idx % 7) as f32) * 0.24;
        let seed = ((form_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ ((idx as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9))
            ^ 0x517C_C1B7_2722_0A95;
        Self {
            override_pack_id: None,
            active_pack_id: None,
            active_pack_edid: String::new(),
            active_pack_type: PACK_TYPE_SANDBOX,
            path: Vec::new(),
            path_idx: 0,
            goal_pos: None,
            repath_timer: 0.0,
            pause_timer: stagger,
            stuck_timer: 0.0,
            last_progress_pos: initial_pos,
            patrol_chain: Vec::new(),
            patrol_cursor: 0,
            patrol_seed_ref: None,
            claimed_furniture_idx: None,
            is_seated: false,
            waiting_for_player: false,
            bark_cooldown: 0.0,
            was_near_player: false,
            forcegreet_done: false,
            rng_state: seed.max(1),
            total_distance_moved: 0.0,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x.max(1);
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn clear_path(&mut self) {
        self.path.clear();
        self.path_idx = 0;
        self.goal_pos = None;
        self.stuck_timer = 0.0;
    }
}

/// Complete per-scene Radiant AI + NavMesh controller.
#[derive(Clone, Debug, Default)]
pub struct RadiantAiState {
    pub navmesh: NavMeshGraph,
    marker_by_id: HashMap<u32, usize>,
    furniture_indices: Vec<usize>,
    patrol_indices: Vec<usize>,
    is_doc_clinic_scene: bool,
    doc_actor_idx: Option<usize>,
    doc_clinic_phase: DocClinicPhase,
    doc_arrived_phase: Option<DocClinicPhase>,
    doc_announced_phase: Option<DocClinicPhase>,
    doc_wait_cue_cooldown: f32,
    doc_wait_for_player: bool,
    global_bark_cooldown: f32,
    actors: Vec<RadiantActorState>,
}

impl Default for DocClinicPhase {
    fn default() -> Self {
        Self::Bedside
    }
}

impl RadiantAiState {
    /// Build a `RadiantAiState` from a loaded `Scene`'s `NAVM` records, `SceneMarker`s, and actors.
    pub fn new(scene: &Scene, _esm: &EsmIndex) -> Self {
        let navmesh = NavMeshGraph::from_records(&scene.navmeshes);
        let mut marker_by_id = HashMap::with_capacity(scene.markers.len());
        let mut furniture_indices = Vec::new();
        let mut patrol_indices = Vec::new();

        for (i, m) in scene.markers.iter().enumerate() {
            marker_by_id.insert(m.form_id, i);
            if m.is_furniture {
                furniture_indices.push(i);
            }
            if m.is_patrol_point || m.linked_ref_id.is_some() {
                patrol_indices.push(i);
            }
        }

        let is_doc_clinic_scene = scene.name.eq_ignore_ascii_case("GSDocMitchellHouse")
            || scene
                .display_name
                .to_ascii_lowercase()
                .contains("mitchell");

        let doc_actor_idx = scene.actors.iter().position(|a| {
            let low = format!("{} {}", a.edid, a.name).to_ascii_lowercase();
            low.contains("docmitchell") || low.contains("doc mitchell")
        });

        let actors = scene
            .actors
            .iter()
            .enumerate()
            .map(|(i, a)| RadiantActorState::new(i, a.form_id, a.transform.translation))
            .collect();

        Self {
            navmesh,
            marker_by_id,
            furniture_indices,
            patrol_indices,
            is_doc_clinic_scene,
            doc_actor_idx,
            doc_clinic_phase: DocClinicPhase::Bedside,
            doc_arrived_phase: None,
            doc_announced_phase: None,
            doc_wait_cue_cooldown: 0.0,
            doc_wait_for_player: true,
            global_bark_cooldown: 0.0,
            actors,
        }
    }

    pub fn is_doc_clinic(&self) -> bool {
        self.is_doc_clinic_scene
    }

    pub fn doc_clinic_phase(&self) -> DocClinicPhase {
        self.doc_clinic_phase
    }

    pub fn doc_actor_idx(&self) -> Option<usize> {
        self.doc_actor_idx
    }

    /// True once Doc Mitchell has walked to and arrived at the marker for `phase`.
    pub fn is_doc_arrived_at(&self, phase: DocClinicPhase) -> bool {
        self.doc_clinic_phase == phase && self.doc_arrived_phase == Some(phase)
    }

    /// Control whether Doc Mitchell pauses during clinic escort if the player lags >260u behind.
    pub fn set_doc_wait_for_player(&mut self, wait: bool) {
        self.doc_wait_for_player = wait;
    }

    /// Set a script/quest-level override `PACK` FormID on an actor (highest priority).
    pub fn set_override_package(&mut self, actor_idx: usize, pack_id: Option<u32>) {
        if let Some(st) = self.actors.get_mut(actor_idx) {
            if st.override_pack_id != pack_id {
                st.override_pack_id = pack_id;
                st.clear_path();
                st.pause_timer = 0.0;
            }
        }
    }

    /// Explicitly advance or set Doc Mitchell's clinic escort phase inside `GSDocMitchellHouse`.
    pub fn set_doc_clinic_phase(&mut self, phase: DocClinicPhase) {
        if !self.is_doc_clinic_scene || self.doc_clinic_phase == phase {
            return;
        }
        self.doc_clinic_phase = phase;
        self.doc_arrived_phase = None;
        self.doc_wait_cue_cooldown = 0.0;
        if let Some(doc_idx) = self.doc_actor_idx {
            if let Some(st) = self.actors.get_mut(doc_idx) {
                st.clear_path();
                st.pause_timer = 0.0;
                st.is_seated = false;
                st.claimed_furniture_idx = None;
            }
        }
    }

    /// Advance Doc Mitchell's clinic escort phase by one logical stage if in `GSDocMitchellHouse`.
    pub fn advance_doc_clinic_phase(&mut self) {
        let next = match self.doc_clinic_phase {
            DocClinicPhase::Bedside => DocClinicPhase::ToVigorTester,
            DocClinicPhase::ToVigorTester => DocClinicPhase::ToLivingRoom,
            DocClinicPhase::ToLivingRoom => DocClinicPhase::ToFrontDoor,
            DocClinicPhase::ToFrontDoor => DocClinicPhase::Sandbox,
            DocClinicPhase::Sandbox => DocClinicPhase::Sandbox,
        };
        self.set_doc_clinic_phase(next);
    }

    /// Synchronize Doc Mitchell's clinic escort phase automatically with `RpgState` progression.
    /// Monotonically advances (`Bedside -> ToVigorTester -> ToFrontDoor -> Sandbox`) so authentic
    /// progression drives Doc immediately after Bedside greeting close, CharGen confirm, and
    /// Front Door Pip-Boy handoff while preserving explicit phase overrides in tests.
    pub fn sync_doc_clinic_with_rpg(&mut self, rpg: &RpgState, _scene: &Scene) {
        if !self.is_doc_clinic_scene {
            return;
        }
        let target_phase = if rpg.has_pipboy || rpg.doc_clinic_stage >= DOC_CLINIC_STAGE_COMPLETE {
            DocClinicPhase::Sandbox
        } else if rpg.doc_clinic_stage >= DOC_CLINIC_STAGE_TO_FRONT_DOOR || rpg.char_created {
            DocClinicPhase::ToFrontDoor
        } else if rpg.doc_clinic_stage >= DOC_CLINIC_STAGE_TO_TESTER {
            DocClinicPhase::ToVigorTester
        } else {
            DocClinicPhase::Bedside
        };
        if target_phase > self.doc_clinic_phase {
            self.set_doc_clinic_phase(target_phase);
        }
    }

    /// Immediately re-evaluate all NPC Radiant AI `PACK` schedules after a Sleep / Wait time jump
    /// so townsfolk switch smoothly between daytime Sandbox/Eat/Patrol and nighttime Sleep packages.
    pub fn refresh_after_time_skip(
        &mut self,
        game_hour: f32,
        player_foot_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        runtimes: &mut [ActorRuntime],
    ) -> usize {
        let mut changed = 0usize;
        let prev_packs: Vec<Option<u32>> = self.actors.iter().map(|a| a.active_pack_id).collect();
        for st in &mut self.actors {
            st.clear_path();
            st.pause_timer = 0.0;
            st.claimed_furniture_idx = None;
            st.is_seated = false;
        }
        let _ = self.step(
            0.05,
            game_hour,
            player_foot_pos,
            true,
            None,
            scene,
            esm,
            rpg,
            runtimes,
        );
        for (i, st) in self.actors.iter().enumerate() {
            if prev_packs.get(i).copied().flatten() != st.active_pack_id {
                changed += 1;
            }
        }
        changed
    }

    /// Inspect an actor's current Radiant AI status (for HUD debug & E2E verification).
    pub fn actor_snapshot(&self, actor_idx: usize) -> Option<RadiantActorSnapshot> {
        let st = self.actors.get(actor_idx)?;
        Some(RadiantActorSnapshot {
            active_pack_id: st.active_pack_id,
            active_pack_edid: st.active_pack_edid.clone(),
            active_pack_type: st.active_pack_type,
            waypoints_remaining: st.path.len().saturating_sub(st.path_idx),
            is_seated: st.is_seated,
            total_distance_moved: st.total_distance_moved,
            waiting_for_player: st.waiting_for_player,
        })
    }

    /// Find the world position of a Doc Mitchell clinic escort waypoint for a given phase.
    pub fn resolve_doc_clinic_target(&self, phase: DocClinicPhase, scene: &Scene) -> Option<Vec3> {
        let by_edid_or_id = |needle: &str, form_id: u32| -> Option<Vec3> {
            if let Some(&idx) = self.marker_by_id.get(&form_id) {
                return Some(scene.markers[idx].pos);
            }
            let low = needle.to_ascii_lowercase();
            scene
                .markers
                .iter()
                .find(|m| m.edid.to_ascii_lowercase().contains(&low))
                .map(|m| m.pos)
        };

        match phase {
            DocClinicPhase::Bedside => by_edid_or_id("beside", DOC_MARKER_BEDSIDE)
                .or_else(|| by_edid_or_id("firstposition", 0x0010_4C0D)),
            DocClinicPhase::ToVigorTester => by_edid_or_id("facetester", DOC_MARKER_VIGOR_TESTER)
                .or_else(|| {
                    scene
                        .activators
                        .iter()
                        .find(|a| a.is_vigor_tester())
                        .map(|a| Vec3::new(a.pos.x + 65.0, a.pos.y + 30.0, a.pos.z))
                }),
            DocClinicPhase::ToLivingRoom => by_edid_or_id("exammarker", DOC_MARKER_LIVING_ROOM)
                .or_else(|| by_edid_or_id("docmitchellchair", 0x0010_55B8))
                .or_else(|| by_edid_or_id("docmitchellcouch", 0x0010_3E55)),
            DocClinicPhase::ToFrontDoor => by_edid_or_id("exitmarker", DOC_MARKER_FRONT_DOOR)
                .or_else(|| {
                    scene.doors.first().map(|d| {
                        let c = d.aabb.center();
                        Vec3::new(c.x - 85.0, c.y + 75.0, c.z)
                    })
                }),
            DocClinicPhase::Sandbox => None,
        }
    }

    /// Advance Radiant AI for all living non-combat actors by `dt` seconds.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f32,
        game_hour: f32,
        player_foot_pos: Vec3,
        suppress_barks: bool,
        dialogue_actor_idx: Option<usize>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        runtimes: &mut [ActorRuntime],
    ) -> RadiantTickEvents {
        let dt = dt.clamp(0.0001, 0.1);
        let mut events = RadiantTickEvents::default();

        if self.actors.len() != scene.actors.len() {
            *self = Self::new(scene, esm);
        }

        if self.global_bark_cooldown > 0.0 {
            self.global_bark_cooldown = (self.global_bark_cooldown - dt).max(0.0);
        }
        if self.doc_wait_cue_cooldown > 0.0 {
            self.doc_wait_cue_cooldown = (self.doc_wait_cue_cooldown - dt).max(0.0);
        }

        // Keep Doc Mitchell clinic escort synced with RPG state unless explicitly overridden.
        self.sync_doc_clinic_with_rpg(rpg, scene);

        // Snapshot current actor positions for Follow/Accompany targets & furniture claims.
        let actor_positions: Vec<(u32, u32, Vec3, bool)> = scene
            .actors
            .iter()
            .zip(runtimes.iter())
            .map(|(a, rt)| (a.form_id, a.base_id, rt.pos, rt.is_alive_active()))
            .collect();

        let claimed_furniture: HashSet<usize> = self
            .actors
            .iter()
            .filter_map(|s| s.claimed_furniture_idx)
            .collect();

        let count = scene
            .actors
            .len()
            .min(runtimes.len())
            .min(self.actors.len());

        for i in 0..count {
            let actor = &scene.actors[i];
            let rt = &mut runtimes[i];

            if self.actors[i].bark_cooldown > 0.0 {
                self.actors[i].bark_cooldown = (self.actors[i].bark_cooldown - dt).max(0.0);
            }

            if !rt.is_alive_active() {
                self.actors[i].claimed_furniture_idx = None;
                self.actors[i].is_seated = false;
                continue;
            }

            // Skip hostile / active combat actors (combat AI in `step_actors_ai` owns them).
            if rt.hostile || matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack) {
                self.actors[i].claimed_furniture_idx = None;
                self.actors[i].is_seated = false;
                self.actors[i].waiting_for_player = false;
                continue;
            }

            // Freeze locomotion for the actor currently speaking in full-screen dialogue.
            if dialogue_actor_idx == Some(i) {
                rt.state = ActorAiState::Idle;
                self.actors[i].waiting_for_player = false;
                continue;
            }

            let dist_to_player = horiz_dist(rt.pos, player_foot_pos);

            // 1. Companion Follow (`rt.following_player`, e.g., Sunny Smiles & Cheyenne)
            if rt.following_player {
                self.actors[i].active_pack_type = PACK_TYPE_FOLLOW;
                self.actors[i].active_pack_edid = "CompanionFollow".to_string();
                self.actors[i].is_seated = false;
                self.actors[i].claimed_furniture_idx = None;
                self.step_follow_target(
                    i,
                    dt,
                    player_foot_pos,
                    155.0,
                    225.0,
                    actor,
                    rt,
                    &scene.collider,
                );
                continue;
            }

            // 2. Doc Mitchell authentic data-driven clinic escort inside `GSDocMitchellHouse`
            if self.is_doc_clinic_scene && self.doc_actor_idx == Some(i) {
                let phase = self.doc_clinic_phase;
                if phase != DocClinicPhase::Sandbox {
                    if let Some(target_pos) = self.resolve_doc_clinic_target(phase, scene) {
                        let (pack_edid, pack_id, is_escort) = match phase {
                            DocClinicPhase::Bedside => (
                                "VCG01DocMitchellBedsideStandingPackage",
                                esm.find_package_by_edid("VCG01DocMitchellBedsideStandingPackage")
                                    .map(|p| p.form_id)
                                    .or(Some(DOC_PACK_BEDSIDE)),
                                false,
                            ),
                            DocClinicPhase::ToVigorTester => (
                                DOC_PACK_TO_TESTER_EDID,
                                esm.find_package_by_edid(DOC_PACK_TO_TESTER_EDID)
                                    .map(|p| p.form_id),
                                true,
                            ),
                            DocClinicPhase::ToLivingRoom => (
                                DOC_PACK_TO_EXAM_EDID,
                                esm.find_package_by_edid(DOC_PACK_TO_EXAM_EDID)
                                    .map(|p| p.form_id),
                                true,
                            ),
                            DocClinicPhase::ToFrontDoor => (
                                DOC_PACK_TO_EXIT_EDID,
                                esm.find_package_by_edid(DOC_PACK_TO_EXIT_EDID)
                                    .map(|p| p.form_id),
                                true,
                            ),
                            DocClinicPhase::Sandbox => (
                                DOC_PACK_SANDBOX_EDID,
                                esm.find_package_by_edid(DOC_PACK_SANDBOX_EDID)
                                    .map(|p| p.form_id),
                                false,
                            ),
                        };
                        self.actors[i].active_pack_id = pack_id;
                        self.actors[i].active_pack_edid = pack_edid.to_string();
                        self.actors[i].active_pack_type = if is_escort {
                            PACK_TYPE_ESCORT
                        } else {
                            PACK_TYPE_TRAVEL
                        };

                        // Emit immediate unmistakable escort cue when Doc begins leading to Tester / Front Door
                        if is_escort && self.doc_announced_phase != Some(phase) {
                            self.doc_announced_phase = Some(phase);
                            match phase {
                                DocClinicPhase::ToVigorTester => {
                                    events.escort_cues.push(EscortCueEvent {
                                        actor_idx: i,
                                        speaker_name: actor.name.clone(),
                                        text_en: "Come on, let's get you over to the Vit-o-matic Vigor Tester.",
                                        text_zh: "米切尔医生正带你前往活力测试机，请跟紧他。",
                                    });
                                }
                                DocClinicPhase::ToFrontDoor => {
                                    events.escort_cues.push(EscortCueEvent {
                                        actor_idx: i,
                                        speaker_name: actor.name.clone(),
                                        text_en: "Looking good! Follow me to the front door and I'll hand back your things.",
                                        text_zh: "状态不错！跟我前往诊所大门口领取你的装备。",
                                    });
                                }
                                _ => {}
                            }
                        }

                        let was_waiting = self.actors[i].waiting_for_player;
                        let arrived = self.step_travel_or_escort(
                            i,
                            dt,
                            target_pos,
                            is_escort && self.doc_wait_for_player,
                            player_foot_pos,
                            150.0,
                            actor,
                            rt,
                            &scene.collider,
                        );
                        if !arrived
                            && is_escort
                            && self.actors[i].waiting_for_player
                            && (!was_waiting || self.doc_wait_cue_cooldown <= 0.0)
                        {
                            self.doc_wait_cue_cooldown = 7.5;
                            let (en, zh) = if phase == DocClinicPhase::ToFrontDoor {
                                (
                                    "Right this way — follow me to the front door.",
                                    "这边走——跟紧我，去诊所大门口。",
                                )
                            } else {
                                (
                                    "Right this way — follow me to the Vigor Tester.",
                                    "这边走——跟紧我，去活力测试机。",
                                )
                            };
                            events.escort_cues.push(EscortCueEvent {
                                actor_idx: i,
                                speaker_name: actor.name.clone(),
                                text_en: en,
                                text_zh: zh,
                            });
                        }
                        if arrived {
                            let just_arrived = self.doc_arrived_phase != Some(phase);
                            self.doc_arrived_phase = Some(phase);
                            // Face the player cleanly upon arriving at clinic checkpoint!
                            let target_yaw = actor_facing_yaw_rad(
                                player_foot_pos.x - rt.pos.x,
                                player_foot_pos.y - rt.pos.y,
                                actor.is_creature,
                            );
                            rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, target_yaw, dt * 4.5);
                            if just_arrived && phase == DocClinicPhase::ToFrontDoor && !rpg.has_pipboy
                            {
                                events.escort_cues.push(EscortCueEvent {
                                    actor_idx: i,
                                    speaker_name: actor.name.clone(),
                                    text_en: "Here by the door — step over and I'll hand back your Pip-Boy and gear.",
                                    text_zh: "我到大门口了——过来领取你的哔哔小子与随身装备吧。",
                                });
                            }
                            // After reaching living room post-CharGen, proceed to front door once player approaches.
                            if phase == DocClinicPhase::ToLivingRoom
                                && rpg.char_created
                                && !rpg.has_pipboy
                                && dist_to_player < 260.0
                            {
                                self.set_doc_clinic_phase(DocClinicPhase::ToFrontDoor);
                            }
                        }
                        self.maybe_emit_ambient_bark(
                            i,
                            dist_to_player,
                            suppress_barks,
                            actor,
                            scene,
                            esm,
                            rpg,
                            &mut events,
                        );
                        continue;
                    }
                }
            }

            // 3. Evaluate generic `PACK` stack from ESM (`override_pack_id` -> `PKID` list)
            let chosen_pack = self.select_active_package(i, game_hour, actor, scene, esm, rpg);

            let (pack_id, pack_edid, pack_type, loc_ref_id, loc_radius, target_ref_id) =
                if let Some(pack) = chosen_pack {
                    (
                        Some(pack.form_id),
                        pack.edid.clone(),
                        pack.package_type,
                        pack.location.as_ref().map(|l| l.loc_id),
                        pack.location.as_ref().map(|l| l.radius).unwrap_or(420),
                        pack.target.as_ref().map(|t| t.target_id),
                    )
                } else {
                    (
                        None,
                        "DefaultSandbox".to_string(),
                        PACK_TYPE_SANDBOX,
                        None,
                        340,
                        None,
                    )
                };

            if self.actors[i].active_pack_id != pack_id {
                self.actors[i].active_pack_id = pack_id;
                self.actors[i].active_pack_edid = pack_edid;
                self.actors[i].active_pack_type = pack_type;
                self.actors[i].clear_path();
                self.actors[i].waiting_for_player = false;
            }

            match pack_type {
                PACK_TYPE_PATROL => {
                    self.step_patrol(i, dt, loc_ref_id, actor, rt, scene);
                }
                PACK_TYPE_TRAVEL | PACK_TYPE_GUARD | PACK_TYPE_USE_ITEM_AT => {
                    let dest = self
                        .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                        .or_else(|| self.resolve_ref_position(target_ref_id, &actor_positions, scene))
                        .unwrap_or(rt.home_pos);
                    self.step_travel_or_escort(
                        i,
                        dt,
                        dest,
                        false,
                        player_foot_pos,
                        108.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                }
                PACK_TYPE_ESCORT => {
                    let dest = self
                        .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                        .or_else(|| self.resolve_ref_position(target_ref_id, &actor_positions, scene))
                        .unwrap_or(rt.home_pos);
                    self.step_travel_or_escort(
                        i,
                        dt,
                        dest,
                        true,
                        player_foot_pos,
                        108.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                }
                PACK_TYPE_DIALOGUE => {
                    // ForceGreet / Dialogue approach: approach player within talk range if nearby.
                    if !self.actors[i].forcegreet_done
                        && dist_to_player < 850.0
                        && dist_to_player > 135.0
                    {
                        self.step_travel_or_escort(
                            i,
                            dt,
                            player_foot_pos,
                            false,
                            player_foot_pos,
                            115.0,
                            actor,
                            rt,
                            &scene.collider,
                        );
                    } else {
                        if dist_to_player <= 165.0 {
                            self.actors[i].forcegreet_done = true;
                        }
                        // Fallback to gentle sandbox around home/location if player isn't right here
                        if dist_to_player > 360.0 {
                            let anchor = self
                                .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                                .unwrap_or(rt.home_pos);
                            let radius = (loc_radius as f32).clamp(180.0, 560.0);
                            self.step_sandbox(
                                i,
                                dt,
                                anchor,
                                radius,
                                &claimed_furniture,
                                actor,
                                rt,
                                scene,
                            );
                        } else {
                            rt.state = ActorAiState::Idle;
                        }
                    }
                }
                PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY => {
                    let follow_pos = self
                        .resolve_ref_position(target_ref_id, &actor_positions, scene)
                        .or_else(|| {
                            // Cheyenne accompanies Sunny Smiles if present in the same scene!
                            let low = actor.edid.to_ascii_lowercase();
                            if low.contains("cheyenne") {
                                scene.actors.iter().enumerate().find_map(|(j, a)| {
                                    if a.edid.to_ascii_lowercase().contains("sunny")
                                        && actor_positions[j].3
                                    {
                                        Some(actor_positions[j].2)
                                    } else {
                                        None
                                    }
                                })
                            } else {
                                None
                            }
                        })
                        .unwrap_or(player_foot_pos);
                    self.step_follow_target(
                        i,
                        dt,
                        follow_pos,
                        140.0,
                        230.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                }
                PACK_TYPE_EAT | PACK_TYPE_SLEEP => {
                    self.step_eat_or_sleep(
                        i,
                        dt,
                        loc_ref_id,
                        pack_type == PACK_TYPE_SLEEP,
                        &claimed_furniture,
                        actor,
                        rt,
                        scene,
                    );
                }
                PACK_TYPE_FLEE_NOT_COMBAT => {
                    let safe_pos = self
                        .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                        .or_else(|| {
                            scene
                                .doors
                                .iter()
                                .find(|d| {
                                    d.dest_cell_name.to_ascii_lowercase().contains("saloon")
                                        || d.name.to_ascii_lowercase().contains("saloon")
                                })
                                .or_else(|| scene.doors.first())
                                .map(|d| d.aabb.center())
                        })
                        .unwrap_or(rt.home_pos);
                    self.step_travel_or_escort(
                        i,
                        dt,
                        safe_pos,
                        false,
                        player_foot_pos,
                        148.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                }
                PACK_TYPE_SANDBOX | PACK_TYPE_WANDER | _ => {
                    let anchor = self
                        .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                        .unwrap_or(rt.home_pos);
                    let radius = if loc_radius > 0 {
                        (loc_radius as f32).clamp(180.0, 620.0)
                    } else {
                        400.0
                    };
                    self.step_sandbox(
                        i,
                        dt,
                        anchor,
                        radius,
                        &claimed_furniture,
                        actor,
                        rt,
                        scene,
                    );
                }
            }

            // 4. Head / body tracking when player is close (`<= 350u`) and NPC is stationary
            if dist_to_player <= 350.0
                && !matches!(
                    rt.state,
                    ActorAiState::Walk
                        | ActorAiState::Follow
                        | ActorAiState::Chase
                        | ActorAiState::Attack
                )
            {
                let target_yaw = actor_facing_yaw_rad(
                    player_foot_pos.x - rt.pos.x,
                    player_foot_pos.y - rt.pos.y,
                    actor.is_creature,
                );
                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, target_yaw, dt * 3.8);
                rt.update_aabb_public(actor);
            }

            // 5. Ambient `HELLO` voice bark + subtitle when player approaches (`<= 260u`)
            self.maybe_emit_ambient_bark(
                i,
                dist_to_player,
                suppress_barks,
                actor,
                scene,
                esm,
                rpg,
                &mut events,
            );
        }

        events
    }

    fn select_active_package<'a>(
        &self,
        actor_idx: usize,
        game_hour: f32,
        actor: &ActorInstance,
        scene: &Scene,
        esm: &'a EsmIndex,
        rpg: &RpgState,
    ) -> Option<&'a PackageRecord> {
        // Priority 1: Explicit script/quest override package.
        if let Some(ov_id) = self.actors[actor_idx].override_pack_id {
            if let Some(pack) = esm.packages.get(&ov_id) {
                return Some(pack);
            }
        }

        let pkg_ids = esm.resolve_actor_packages(actor.base_id, actor.is_creature);
        if pkg_ids.is_empty() {
            return None;
        }

        let cond_ctx = rpg.build_condition_context_for_actor(
            esm,
            actor.base_id,
            actor.race_id,
            actor.is_creature,
            scene.cell_form_id,
        );
        let in_gunfight = rpg.gunfight_started && !rpg.gunfight_victory;
        let actor_low = actor.edid.to_ascii_lowercase();

        let mut fallback_out_of_scene: Option<&'a PackageRecord> = None;
        let mut fallback_sleep: Option<&'a PackageRecord> = None;

        for pid in pkg_ids {
            let Some(pack) = esm.packages.get(&pid) else {
                continue;
            };
            if !pack.schedule.is_active_at_hour(game_hour) {
                continue;
            }

            let edid_low = pack.edid.to_ascii_lowercase();
            let is_combat_or_flee_pkg = pack.package_type == PACK_TYPE_FLEE_NOT_COMBAT
                || pack.package_type == PACK_TYPE_AMBUSH
                || edid_low.contains("gunfight")
                || edid_low.contains("militia")
                || edid_low.contains("hideinsaloon")
                || edid_low.contains("flee")
                || edid_low.contains("ambush");
            if is_combat_or_flee_pkg {
                if !in_gunfight {
                    continue;
                }
                if edid_low.contains("hideinsaloon")
                    && actor_low.contains("easypete")
                    && rpg.recruited_easy_pete
                {
                    continue;
                }
            }

            // Evaluate supported `CTDA` conditions; reject when explicitly false.
            let mut cond_ok = true;
            for cond in &pack.conditions {
                if eval_condition(cond, &cond_ctx) == Some(false) {
                    cond_ok = false;
                    break;
                }
            }
            if !cond_ok {
                continue;
            }

            // Prefer packages whose `PLDT` reference actually exists in the current scene.
            let target_in_scene = match pack.location.as_ref() {
                None => true,
                Some(loc) => match loc.loc_type {
                    0 => {
                        loc.loc_id == 0
                            || self.marker_by_id.contains_key(&loc.loc_id)
                            || scene.doors.iter().any(|d| d.form_id == loc.loc_id)
                            || scene.actors.iter().any(|a| a.form_id == loc.loc_id)
                    }
                    1 => scene.cell_form_id == Some(loc.loc_id),
                    _ => true,
                },
            };

            if target_in_scene {
                return Some(pack);
            } else if fallback_out_of_scene.is_none()
                && !matches!(pack.package_type, PACK_TYPE_SLEEP | PACK_TYPE_TRAVEL)
            {
                fallback_out_of_scene = Some(pack);
            } else if fallback_sleep.is_none() && pack.package_type == PACK_TYPE_SLEEP {
                fallback_sleep = Some(pack);
            }
        }

        fallback_out_of_scene.or(fallback_sleep)
    }

    fn resolve_ref_position(
        &self,
        ref_id: Option<u32>,
        actor_positions: &[(u32, u32, Vec3, bool)],
        scene: &Scene,
    ) -> Option<Vec3> {
        let id = ref_id?;
        if id == 0 {
            return None;
        }
        if let Some(&idx) = self.marker_by_id.get(&id) {
            return Some(scene.markers[idx].pos);
        }
        if let Some(d) = scene.doors.iter().find(|d| d.form_id == id) {
            return Some(d.aabb.center());
        }
        if let Some(&(_, _, pos, alive)) = actor_positions
            .iter()
            .find(|&&(fid, bid, _, _)| fid == id || bid == id)
        {
            if alive {
                return Some(pos);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn step_travel_or_escort(
        &mut self,
        actor_idx: usize,
        dt: f32,
        goal: Vec3,
        escort_wait_player: bool,
        player_foot_pos: Vec3,
        walk_speed: f32,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        collider: &SpatialCollider,
    ) -> bool {
        let dist_to_goal = horiz_dist(rt.pos, goal);
        if dist_to_goal <= 36.0 {
            self.actors[actor_idx].clear_path();
            self.actors[actor_idx].waiting_for_player = false;
            rt.state = ActorAiState::Idle;
            return true;
        }

        // Escort pause-and-look-back if the player falls > 260u behind while escorting (resume < 210u)!
        if escort_wait_player {
            let p_dist = horiz_dist(rt.pos, player_foot_pos);
            let p_to_goal = horiz_dist(player_foot_pos, goal);
            let waiting = if self.actors[actor_idx].waiting_for_player {
                p_dist >= 210.0 && p_to_goal > dist_to_goal
            } else {
                p_dist > 260.0 && p_to_goal > dist_to_goal + 24.0
            };
            if waiting {
                self.actors[actor_idx].waiting_for_player = true;
                rt.state = ActorAiState::Idle;
                let yaw = actor_facing_yaw_rad(
                    player_foot_pos.x - rt.pos.x,
                    player_foot_pos.y - rt.pos.y,
                    actor.is_creature,
                );
                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, yaw, dt * 4.5);
                rt.update_aabb_public(actor);
                return false;
            }
            self.actors[actor_idx].waiting_for_player = false;
        }

        self.ensure_path_to(actor_idx, rt.pos, goal, dt);
        self.advance_along_path(actor_idx, dt, walk_speed, actor, rt, collider);
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn step_follow_target(
        &mut self,
        actor_idx: usize,
        dt: f32,
        target_pos: Vec3,
        min_spacing: f32,
        max_spacing: f32,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        collider: &SpatialCollider,
    ) {
        let dist = horiz_dist(rt.pos, target_pos);
        if dist <= min_spacing {
            self.actors[actor_idx].clear_path();
            rt.state = ActorAiState::Idle;
            let yaw = actor_facing_yaw_rad(
                target_pos.x - rt.pos.x,
                target_pos.y - rt.pos.y,
                actor.is_creature,
            );
            rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, yaw, dt * 4.2);
            rt.update_aabb_public(actor);
            return;
        }
        if dist <= max_spacing && self.actors[actor_idx].path.is_empty() {
            rt.state = ActorAiState::Idle;
            return;
        }

        let speed = if dist > 460.0 { 165.0 } else { 126.0 };
        self.ensure_path_to(actor_idx, rt.pos, target_pos, dt);
        self.advance_along_path(actor_idx, dt, speed, actor, rt, collider);
        if rt.state == ActorAiState::Walk {
            rt.state = ActorAiState::Follow;
        }
    }

    fn step_patrol(
        &mut self,
        actor_idx: usize,
        dt: f32,
        seed_ref: Option<u32>,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        scene: &Scene,
    ) {
        if self.actors[actor_idx].patrol_chain.is_empty()
            || self.actors[actor_idx].patrol_seed_ref != seed_ref
        {
            let chain = self.build_patrol_chain(seed_ref, rt.home_pos, scene);
            self.actors[actor_idx].patrol_chain = chain;
            self.actors[actor_idx].patrol_cursor = 0;
            self.actors[actor_idx].patrol_seed_ref = seed_ref;
            self.actors[actor_idx].clear_path();
            // Start patrolling immediately on first entry into Goodsprings!
            self.actors[actor_idx].pause_timer = 0.25;
        }

        if self.actors[actor_idx].patrol_chain.is_empty() {
            // Fallback to wide NavMesh sandbox if no patrol markers exist in this scene.
            let empty_claims = HashSet::new();
            self.step_sandbox(actor_idx, dt, rt.home_pos, 480.0, &empty_claims, actor, rt, scene);
            return;
        }

        if self.actors[actor_idx].pause_timer > 0.0 {
            self.actors[actor_idx].pause_timer = (self.actors[actor_idx].pause_timer - dt).max(0.0);
            rt.state = ActorAiState::Idle;
            return;
        }

        let cursor = self.actors[actor_idx].patrol_cursor % self.actors[actor_idx].patrol_chain.len();
        let marker_idx = self.actors[actor_idx].patrol_chain[cursor];
        let marker = &scene.markers[marker_idx];
        let goal = marker.pos;

        if horiz_dist(rt.pos, goal) <= 48.0 {
            let idle_secs = marker.patrol_idle_secs.unwrap_or(2.2).clamp(1.0, 6.0);
            self.actors[actor_idx].pause_timer = idle_secs;
            self.actors[actor_idx].patrol_cursor =
                (cursor + 1) % self.actors[actor_idx].patrol_chain.len();
            self.actors[actor_idx].clear_path();
            rt.state = ActorAiState::Idle;
            return;
        }

        self.ensure_path_to(actor_idx, rt.pos, goal, dt);
        let speed = if actor.is_creature { 118.0 } else { 104.0 };
        self.advance_along_path(actor_idx, dt, speed, actor, rt, &scene.collider);
    }

    fn build_patrol_chain(
        &self,
        seed_ref: Option<u32>,
        home_pos: Vec3,
        scene: &Scene,
    ) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut visited = HashSet::new();

        let start_idx = seed_ref
            .and_then(|id| self.marker_by_id.get(&id).copied())
            .or_else(|| {
                self.patrol_indices
                    .iter()
                    .copied()
                    .min_by(|&a, &b| {
                        horiz_dist(scene.markers[a].pos, home_pos)
                            .total_cmp(&horiz_dist(scene.markers[b].pos, home_pos))
                    })
            });

        let Some(mut cur_idx) = start_idx else {
            return chain;
        };

        for _ in 0..32 {
            if !visited.insert(cur_idx) {
                break;
            }
            chain.push(cur_idx);
            let cur = &scene.markers[cur_idx];
            if let Some(next_id) = cur.linked_ref_id {
                if let Some(&next_idx) = self.marker_by_id.get(&next_id) {
                    cur_idx = next_idx;
                    continue;
                }
            }
            // Linked ref exited the loaded cell ring — hop to another nearby unvisited patrol point
            // in the same scene (e.g. Victor's second half of Goodsprings circuit) before looping!
            let cur_pos = cur.pos;
            let next_in_scene = self
                .patrol_indices
                .iter()
                .copied()
                .filter(|idx| {
                    !visited.contains(idx)
                        && scene.markers[*idx].is_patrol_point
                        && horiz_dist(scene.markers[*idx].pos, cur_pos) < 3200.0
                })
                .min_by(|&a, &b| {
                    horiz_dist(scene.markers[a].pos, cur_pos)
                        .total_cmp(&horiz_dist(scene.markers[b].pos, cur_pos))
                });
            if let Some(ni) = next_in_scene {
                cur_idx = ni;
            } else {
                break;
            }
        }

        // If chain only had 1 in-scene point, include any other nearby patrol markers so the actor moves.
        if chain.len() == 1 {
            let origin = scene.markers[chain[0]].pos;
            let mut extras: Vec<(f32, usize)> = self
                .patrol_indices
                .iter()
                .copied()
                .filter(|&idx| idx != chain[0])
                .map(|idx| (horiz_dist(scene.markers[idx].pos, origin), idx))
                .filter(|&(d, _)| d >= 120.0 && d <= 2600.0)
                .collect();
            extras.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, idx) in extras.into_iter().take(5) {
                chain.push(idx);
            }
        }

        chain
    }

    #[allow(clippy::too_many_arguments)]
    fn step_eat_or_sleep(
        &mut self,
        actor_idx: usize,
        dt: f32,
        loc_ref: Option<u32>,
        is_sleep: bool,
        claimed_furniture: &HashSet<usize>,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        scene: &Scene,
    ) {
        // Resolve explicit marker or nearest unclaimed furniture chair/bed.
        let furn_idx = loc_ref
            .and_then(|id| self.marker_by_id.get(&id).copied())
            .filter(|&idx| scene.markers[idx].is_furniture)
            .or_else(|| self.actors[actor_idx].claimed_furniture_idx)
            .or_else(|| {
                self.find_nearby_furniture(
                    rt.home_pos,
                    560.0,
                    is_sleep,
                    claimed_furniture,
                    scene,
                )
            });

        let goal = if let Some(fi) = furn_idx {
            self.actors[actor_idx].claimed_furniture_idx = Some(fi);
            scene.markers[fi].pos
        } else if let Some(id) = loc_ref {
            self.marker_by_id
                .get(&id)
                .map(|&idx| scene.markers[idx].pos)
                .unwrap_or(rt.home_pos)
        } else {
            rt.home_pos
        };

        if horiz_dist(rt.pos, goal) <= 42.0 {
            self.actors[actor_idx].clear_path();
            self.actors[actor_idx].is_seated = furn_idx.is_some();
            if let Some(fi) = furn_idx {
                let m = &scene.markers[fi];
                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, m.rot_z, dt * 4.0);
                rt.state = ActorAiState::Sit;
            } else {
                rt.state = ActorAiState::Idle;
            }
            rt.update_aabb_public(actor);
            return;
        }

        self.actors[actor_idx].is_seated = false;
        self.ensure_path_to(actor_idx, rt.pos, goal, dt);
        self.advance_along_path(actor_idx, dt, 98.0, actor, rt, &scene.collider);
    }

    #[allow(clippy::too_many_arguments)]
    fn step_sandbox(
        &mut self,
        actor_idx: usize,
        dt: f32,
        anchor: Vec3,
        radius: f32,
        claimed_furniture: &HashSet<usize>,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        scene: &Scene,
    ) {
        if self.actors[actor_idx].pause_timer > 0.0 {
            self.actors[actor_idx].pause_timer = (self.actors[actor_idx].pause_timer - dt).max(0.0);
            if self.actors[actor_idx].is_seated {
                rt.state = ActorAiState::Sit;
            } else {
                rt.state = ActorAiState::Idle;
            }
            return;
        }

        // If we don't have a goal yet, choose either an unclaimed chair/furniture or a NavMesh point!
        if self.actors[actor_idx].goal_pos.is_none() {
            self.actors[actor_idx].is_seated = false;
            self.actors[actor_idx].claimed_furniture_idx = None;

            let roll = self.actors[actor_idx].next_f32();
            let mut picked_furn: Option<usize> = None;
            if roll < 0.28 && !actor.is_creature {
                picked_furn = self.find_nearby_furniture(
                    anchor,
                    radius.min(520.0),
                    false,
                    claimed_furniture,
                    scene,
                );
                if let Some(fi) = picked_furn {
                    if horiz_dist(rt.pos, scene.markers[fi].pos) < 55.0 {
                        picked_furn = None;
                    }
                }
            }

            let target = if let Some(fi) = picked_furn {
                self.actors[actor_idx].claimed_furniture_idx = Some(fi);
                Some(scene.markers[fi].pos)
            } else if !self.navmesh.is_empty() {
                let mut found = None;
                for _ in 0..6 {
                    let mut rng32 = (self.actors[actor_idx].next_u64() as u32).max(1);
                    if let Some(pt) =
                        self.navmesh
                            .sample_random_point_near(anchor, 90.0, radius, &mut rng32)
                    {
                        if horiz_dist(rt.pos, pt) >= 85.0 {
                            found = Some(pt);
                            break;
                        }
                    }
                }
                found
            } else {
                let ang = self.actors[actor_idx].next_f32() * std::f32::consts::TAU;
                let dist = 110.0 + self.actors[actor_idx].next_f32() * (radius - 110.0).max(80.0);
                Some(Vec3::new(
                    anchor.x + ang.cos() * dist,
                    anchor.y + ang.sin() * dist,
                    anchor.z,
                ))
            };

            if let Some(goal) = target {
                self.ensure_path_to(actor_idx, rt.pos, goal, dt);
            } else {
                self.actors[actor_idx].pause_timer = 3.5;
                rt.state = ActorAiState::Idle;
                return;
            }
        }

        let Some(goal) = self.actors[actor_idx].goal_pos else {
            rt.state = ActorAiState::Idle;
            return;
        };

        if horiz_dist(rt.pos, goal) <= 40.0 {
            let pause = 4.0 + self.actors[actor_idx].next_f32() * 6.5;
            self.actors[actor_idx].pause_timer = pause;
            self.actors[actor_idx].clear_path();
            if let Some(fi) = self.actors[actor_idx].claimed_furniture_idx {
                self.actors[actor_idx].is_seated = true;
                rt.yaw_rad = scene.markers[fi].rot_z;
                rt.state = ActorAiState::Sit;
                rt.update_aabb_public(actor);
            } else {
                self.actors[actor_idx].is_seated = false;
                rt.state = ActorAiState::Idle;
            }
            return;
        }

        self.advance_along_path(actor_idx, dt, 98.0, actor, rt, &scene.collider);
    }

    fn find_nearby_furniture(
        &self,
        center: Vec3,
        radius: f32,
        prefer_bed: bool,
        claimed_furniture: &HashSet<usize>,
        scene: &Scene,
    ) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for &fi in &self.furniture_indices {
            if claimed_furniture.contains(&fi) {
                continue;
            }
            let m: &SceneMarker = &scene.markers[fi];
            let d = horiz_dist(center, m.pos);
            if d > radius || (m.pos.z - center.z).abs() > 140.0 {
                continue;
            }
            let low = m.edid.to_ascii_lowercase();
            let bonus = if prefer_bed && (low.contains("bed") || low.contains("mattress")) {
                -200.0
            } else if !prefer_bed && (low.contains("chair") || low.contains("stool") || low.contains("couch")) {
                -80.0
            } else {
                0.0
            };
            let score = d + bonus;
            if best.map(|(bs, _)| score < bs).unwrap_or(true) {
                best = Some((score, fi));
            }
        }
        best.map(|(_, fi)| fi)
    }

    fn ensure_path_to(&mut self, actor_idx: usize, start: Vec3, goal: Vec3, dt: f32) {
        let st = &mut self.actors[actor_idx];
        st.repath_timer = (st.repath_timer - dt).max(0.0);
        let goal_changed = st
            .goal_pos
            .map(|g| horiz_dist(g, goal) > 48.0)
            .unwrap_or(true);
        if !goal_changed && st.path_idx < st.path.len() && st.repath_timer > 0.0 {
            return;
        }

        st.goal_pos = Some(goal);
        st.repath_timer = 1.25;
        st.stuck_timer = 0.0;
        st.last_progress_pos = start;

        let mut pts = if !self.navmesh.is_empty() {
            self.navmesh.find_path(start, goal)
        } else {
            Vec::new()
        };
        if pts.is_empty() {
            pts.push(goal);
        }
        st.path = pts;
        st.path_idx = 0;
    }

    fn advance_along_path(
        &mut self,
        actor_idx: usize,
        dt: f32,
        speed: f32,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        collider: &SpatialCollider,
    ) {
        let st = &mut self.actors[actor_idx];
        while st.path_idx < st.path.len() && horiz_dist(rt.pos, st.path[st.path_idx]) <= 24.0 {
            st.path_idx += 1;
        }
        if st.path_idx >= st.path.len() {
            st.clear_path();
            rt.state = ActorAiState::Idle;
            return;
        }

        let wp = st.path[st.path_idx];
        let dx = wp.x - rt.pos.x;
        let dy = wp.y - rt.pos.y;
        let d = (dx * dx + dy * dy).sqrt();
        if d < 1e-3 {
            st.path_idx += 1;
            return;
        }

        let step_dist = (speed * dt).min(d);
        let nx = dx / d;
        let ny = dy / d;
        let candidate = Vec3::new(rt.pos.x + nx * step_dist, rt.pos.y + ny * step_dist, rt.pos.z);

        // If on a real NavMesh, follow the NavMesh geometry directly (with vertical snap);
        // otherwise use horizontal capsule collision sliding so off-mesh NPCs don't clip walls.
        let (final_xy, nav_z) = if let Some((_, proj)) = self.navmesh.find_nearest_triangle(candidate)
        {
            if horiz_dist(candidate, proj) <= 44.0 && (proj.z - rt.pos.z).abs() <= 110.0 {
                (Vec3::new(candidate.x, candidate.y, proj.z), Some(proj.z))
            } else {
                let slid = collider.resolve_capsule_horizontal(candidate, 22.0, 90.0, 28.0);
                (slid, None)
            }
        } else {
            let slid = collider.resolve_capsule_horizontal(candidate, 22.0, 90.0, 28.0);
            (slid, None)
        };

        let gz = nav_z
            .or_else(|| {
                collider
                    .ground_height_below(final_xy.x, final_xy.y, rt.pos.z + 56.0, 220.0)
                    .map(|(z, _)| z)
            })
            .or_else(|| collider.terrain().sample(final_xy.x, final_xy.y))
            .unwrap_or(rt.pos.z);

        let moved = horiz_dist(rt.pos, final_xy);
        rt.pos = Vec3::new(final_xy.x, final_xy.y, gz);
        st.total_distance_moved += moved;

        let desired_yaw = actor_facing_yaw_rad(nx, ny, actor.is_creature);
        rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, dt * 6.0);
        rt.state = if moved > 0.05 {
            ActorAiState::Walk
        } else {
            ActorAiState::Idle
        };
        rt.update_aabb_public(actor);

        // Stuck detection: if an NPC can't make >= 12u progress in 1.8s, pause and re-pick cleanly.
        if horiz_dist(rt.pos, st.last_progress_pos) >= 12.0 {
            st.last_progress_pos = rt.pos;
            st.stuck_timer = 0.0;
        } else {
            st.stuck_timer += dt;
            if st.stuck_timer > 1.8 {
                st.clear_path();
                st.pause_timer = 2.0;
                rt.state = ActorAiState::Idle;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn maybe_emit_ambient_bark(
        &mut self,
        actor_idx: usize,
        dist_to_player: f32,
        suppress_barks: bool,
        actor: &ActorInstance,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        events: &mut RadiantTickEvents,
    ) {
        let is_near = dist_to_player <= 260.0;
        let was_near = self.actors[actor_idx].was_near_player;
        self.actors[actor_idx].was_near_player = is_near;

        if suppress_barks || !is_near {
            return;
        }
        // Only talking humanoids and talking robot creatures like Victor emit `HELLO` voice barks.
        let is_talking_creature = actor.is_creature
            && (actor.edid.to_ascii_lowercase().contains("victor")
                || esm
                    .creatures
                    .get(&actor.base_id)
                    .and_then(|c| c.voice_type_id)
                    .is_some());
        if actor.is_creature && !is_talking_creature {
            return;
        }
        if self.actors[actor_idx].bark_cooldown > 0.0 || self.global_bark_cooldown > 0.0 {
            return;
        }
        // Trigger on initial approach OR after per-NPC cooldown expires while player stays nearby.
        if was_near && self.actors[actor_idx].bark_cooldown > 0.0 {
            return;
        }

        let seed = self.actors[actor_idx].next_u64();
        if let Some(bark) = pick_ambient_hello_bark(
            actor_idx,
            actor,
            scene.cell_form_id,
            esm,
            rpg,
            seed,
        ) {
            self.actors[actor_idx].bark_cooldown = 35.0;
            self.global_bark_cooldown = 8.0;
            events.barks.push(bark);
        } else {
            // Avoid scanning every frame if an actor has zero matching HELLO lines in this dataset.
            self.actors[actor_idx].bark_cooldown = 30.0;
        }
    }
}

/// Select an authentic `HELLO` `DIAL`/`INFO` ambient greeting from `EsmIndex` matching
/// `actor`'s `base_id`, `voice_type_id`, `factions`, and gender via `CTDA` conditions.
pub fn pick_ambient_hello_bark(
    actor_idx: usize,
    actor: &ActorInstance,
    cell_form_id: Option<u32>,
    esm: &EsmIndex,
    rpg: &RpgState,
    seed: u64,
) -> Option<AmbientBarkEvent> {
    let db = esm.dialogue();
    let cond_ctx = rpg.build_condition_context_for_actor(
        esm,
        actor.base_id,
        actor.race_id,
        actor.is_creature,
        cell_form_id,
    );
    let voice_type_id = cond_ctx.speaker_voice_type_id;
    let voice_type_edid = voice_type_id
        .and_then(|vid| esm.voice_types.get(&vid))
        .cloned();

    // Find all `HELLO` topic IDs (typically `0x000000D5`, matched generically by EDID).
    let mut tier_specific: Vec<(u32, u8, String, Option<String>)> = Vec::new();
    let mut tier_voice: Vec<(u32, u8, String, Option<String>)> = Vec::new();
    let mut tier_faction: Vec<(u32, u8, String, Option<String>)> = Vec::new();

    for (&dial_id, topic) in &db.topics {
        if !topic.edid.eq_ignore_ascii_case("HELLO") {
            continue;
        }
        let Some(indices) = db.topic_infos.get(&dial_id) else {
            continue;
        };
        for &ii in indices {
            let info = &db.infos[ii];
            let Some(raw_resp) = info.responses.first() else {
                continue;
            };
            let cleaned = strip_dialogue_stage_tags(raw_resp);
            if cleaned.len() < 3 {
                continue;
            }

            // Evaluate `CTDA` conditions; reject any explicit false.
            let mut matched_id = info.speaker_id == Some(actor.base_id);
            let mut matched_voice = false;
            let mut matched_faction = false;
            let mut rejected = false;

            if let Some(spk) = info.speaker_id {
                if spk != actor.base_id {
                    continue;
                }
            }

            for cond in &info.conditions {
                match eval_condition(cond, &cond_ctx) {
                    Some(false) => {
                        rejected = true;
                        break;
                    }
                    Some(true) => match cond.func_id {
                        72 => matched_id = true,
                        427 => matched_voice = true,
                        71 => matched_faction = true,
                        _ => {}
                    },
                    None => {}
                }
            }
            if rejected {
                continue;
            }

            let resp_num = info.response_numbers.first().copied().unwrap_or(1);
            let hint = esm
                .quests
                .get(&info.quest_id)
                .map(|q| format!("{}_HELLO", q.edid));

            if matched_id {
                tier_specific.push((info.form_id, resp_num, cleaned, hint));
            } else if matched_voice {
                tier_voice.push((info.form_id, resp_num, cleaned, hint));
            } else if matched_faction {
                tier_faction.push((info.form_id, resp_num, cleaned, hint));
            }
        }
    }

    let raw_pool = if !tier_specific.is_empty() {
        &tier_specific
    } else if !tier_voice.is_empty() {
        &tier_voice
    } else if !tier_faction.is_empty() {
        &tier_faction
    } else {
        return None;
    };

    // Prefer expressive Fallout greetings (>= 10 chars, e.g. "Howdy, pardner!") over terse 1-word barks.
    let expressive: Vec<&(u32, u8, String, Option<String>)> = raw_pool
        .iter()
        .filter(|(_, _, txt, _)| txt.len() >= 10 && txt.len() <= 110)
        .collect();
    let (info_id, response_num, text, voice_hint) = if !expressive.is_empty() {
        expressive[(seed as usize) % expressive.len()]
    } else {
        &raw_pool[(seed as usize) % raw_pool.len()]
    };
    Some(AmbientBarkEvent {
        actor_idx,
        actor_form_id: actor.form_id,
        speaker_name: actor.name.clone(),
        voice_type_edid,
        info_id: *info_id,
        response_num: *response_num,
        text: text.clone(),
        voice_hint: voice_hint.clone(),
    })
}

#[inline]
fn horiz_dist(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{
        DialogueDatabase, DialogueInfo, DialogueTopic, NavMeshRecord, NavMeshTriangle, NpcRecord,
        PackageLocation, PackageSchedule,
    };
    use openbryo_formats::math::{Aabb, Transform};
    use crate::actors::{ActorRaidRole, FactionGroup};
    use crate::scene::{CameraSpawn, SceneStats};

    fn make_flat_navmesh() -> NavMeshRecord {
        // 800 x 800 walkable quad divided into 2 triangles at Z = 0
        NavMeshRecord {
            form_id: 0x0009_0001,
            cell_id: 0x0001_0001,
            version: 12,
            vertices: vec![
                [0.0, 0.0, 0.0],
                [800.0, 0.0, 0.0],
                [800.0, 800.0, 0.0],
                [0.0, 800.0, 0.0],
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
        }
    }

    fn make_test_actor(form_id: u32, base_id: u32, edid: &str, name: &str, pos: Vec3) -> ActorInstance {
        ActorInstance {
            form_id,
            base_id,
            race_id: None,
            name: name.to_string(),
            edid: edid.to_string(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 100.0,
            attack_damage: 10.0,
            dt: 0.0,
            hostile_by_default: false,
            faction: FactionGroup::Neutral,
            has_ranged_weapon: false,
            raid_role: ActorRaidRole::Normal,
            loot_items: Vec::new(),
            transform: Transform {
                translation: pos,
                ..Transform::IDENTITY
            },
            local_aabb: Aabb {
                min: Vec3::new(-16.0, -16.0, 0.0),
                max: Vec3::new(16.0, 16.0, 128.0),
            },
            local_height: 128.0,
            aabb: Aabb {
                min: pos.add(Vec3::new(-16.0, -16.0, 0.0)),
                max: pos.add(Vec3::new(16.0, 16.0, 128.0)),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    }

    fn make_test_scene(name: &str, actors: Vec<ActorInstance>, markers: Vec<SceneMarker>) -> Scene {
        Scene {
            name: name.to_string(),
            display_name: name.to_string(),
            cell_form_id: Some(0x0001_0001),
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
            doors: Vec::new(),
            actors,
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: vec![make_flat_navmesh()],
            markers,
            triggers: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(100.0, 100.0, 112.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        }
    }

    #[test]
    fn patrol_circuit_and_head_tracking_and_hello_bark_work() {
        let m1 = SceneMarker {
            form_id: 0x0020_0001,
            edid: "Patrol1".to_string(),
            pos: Vec3::new(100.0, 100.0, 0.0),
            rot_z: 0.0,
            is_furniture: false,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Other,
            linked_ref_id: Some(0x0020_0002),
            patrol_idle_secs: Some(1.0),
            is_patrol_point: true,
        };
        let m2 = SceneMarker {
            form_id: 0x0020_0002,
            edid: "Patrol2".to_string(),
            pos: Vec3::new(620.0, 620.0, 0.0),
            rot_z: 0.0,
            is_furniture: false,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Other,
            linked_ref_id: Some(0x0020_0001),
            patrol_idle_secs: Some(1.0),
            is_patrol_point: true,
        };
        let actor = make_test_actor(
            0x0030_0001,
            0x0040_0001,
            "TestPatroller",
            "Victor",
            Vec3::new(120.0, 120.0, 0.0),
        );
        let scene = make_test_scene("Goodsprings", vec![actor], vec![m1, m2]);

        let mut packages = HashMap::new();
        packages.insert(
            0x0050_0001,
            PackageRecord {
                form_id: 0x0050_0001,
                edid: "VictorCircuitPatrol".to_string(),
                package_type: PACK_TYPE_PATROL,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 0,
                    loc_id: 0x0020_0001,
                    radius: 0,
                }),
                target: None,
                conditions: Vec::new(),
            },
        );
        let mut npcs = HashMap::new();
        npcs.insert(
            0x0040_0001,
            NpcRecord {
                form_id: 0x0040_0001,
                edid: "TestPatroller".to_string(),
                full_name: "Victor".to_string(),
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                is_female: false,
                services: 0,
                level: 5,
                base_health: 100,
                aggression: 0,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: vec![0x0050_0001],
                script_id: None,
            },
        );

        let mut dial = DialogueDatabase::default();
        dial.topics.insert(
            0x0000_00D5,
            DialogueTopic {
                form_id: 0x0000_00D5,
                edid: "HELLO".to_string(),
                full_name: String::new(),
                dialogue_type: 6,
                flags: 0,
            },
        );
        dial.infos.push(DialogueInfo {
            form_id: 0x0060_0001,
            dial_id: 0x0000_00D5,
            quest_id: 0,
            prompt_override: None,
            responses: vec!["Howdy, pardner!".to_string()],
            response_numbers: vec![1],
            conditions: Vec::new(),
            linked_topics: Vec::new(),
            speaker_id: Some(0x0040_0001),
            result_scripts: Vec::new(),
        });
        dial.topic_infos.insert(0x0000_00D5, vec![0]);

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
            Some(dial),
        )
        .with_packages(packages);

        let mut rpg = RpgState::default();
        rpg.has_pipboy = false;
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut radiant = RadiantAiState::new(&scene, &esm);

        let start_pos = runtimes[0].pos;
        let mut saw_walk = false;
        let mut saw_bark = false;
        for _ in 0..80 {
            let ev = radiant.step(
                0.05,
                12.0,
                Vec3::new(150.0, 150.0, 0.0),
                false,
                None,
                &scene,
                &esm,
                &rpg,
                &mut runtimes,
            );
            if runtimes[0].state == ActorAiState::Walk {
                saw_walk = true;
            }
            if ev.barks.iter().any(|b| b.text == "Howdy, pardner!") {
                saw_bark = true;
            }
        }

        let moved = horiz_dist(start_pos, runtimes[0].pos);
        assert!(saw_walk, "patrolling actor should enter Walk state");
        assert!(moved > 150.0, "patrolling actor should move > 150u, got {moved:.1}");
        assert!(saw_bark, "approaching actor should emit HELLO bark");
    }

    #[test]
    fn doc_clinic_escort_moves_along_navmesh_and_waits_for_lagging_player() {
        let m_tester = SceneMarker {
            form_id: DOC_MARKER_VIGOR_TESTER,
            edid: "VCG01DocMarkerFaceTesterREF".to_string(),
            pos: Vec3::new(680.0, 680.0, 0.0),
            rot_z: 0.0,
            is_furniture: false,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Other,
            linked_ref_id: None,
            patrol_idle_secs: None,
            is_patrol_point: false,
        };
        let doc = make_test_actor(
            0x0010_4C0F,
            0x0010_4C0C,
            "DocMitchell",
            "Doc Mitchell",
            Vec3::new(100.0, 100.0, 0.0),
        );
        let scene = make_test_scene("GSDocMitchellHouse", vec![doc], vec![m_tester]);
        let esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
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
        );
        let mut rpg = RpgState::default();
        rpg.has_pipboy = false;
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        radiant.set_doc_clinic_phase(DocClinicPhase::ToVigorTester);

        // Player lags at (0, 0) while Doc walks ahead -> Doc should walk then pause & wait!
        let mut waited = false;
        for _ in 0..120 {
            radiant.step(
                0.05,
                10.0,
                Vec3::new(0.0, 0.0, 0.0),
                true,
                None,
                &scene,
                &esm,
                &rpg,
                &mut runtimes,
            );
            if radiant.actor_snapshot(0).unwrap().waiting_for_player {
                waited = true;
                break;
            }
        }
        assert!(waited, "Doc Mitchell escort should pause when player lags >350u behind");

        // Now player catches up -> Doc resumes and arrives at the Vigor Tester!
        for _ in 0..160 {
            let ppos = runtimes[0].pos;
            radiant.step(
                0.05,
                10.0,
                ppos,
                true,
                None,
                &scene,
                &esm,
                &rpg,
                &mut runtimes,
            );
        }
        assert!(
            horiz_dist(runtimes[0].pos, Vec3::new(680.0, 680.0, 0.0)) < 50.0,
            "Doc Mitchell should reach Vigor Tester once player catches up, got {:?}",
            runtimes[0].pos
        );
    }
}
