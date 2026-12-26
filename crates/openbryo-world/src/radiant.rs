//! Generic Bethesda Radiant AI (`PACK`) runtime powered by `NAVM` A* pathfinding,
//! `XLKR`/`XPRD` patrol circuits, `FURN` sitting/sandbox lounging, `PACK_TYPE_DIALOGUE` ForceGreet,
//! `Look`/`StopLook` continuous gaze tracking, `evp`/`AddScriptPackage` overrides, and ambient
//! `HELLO` voice barks.

mod detour;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use openbryo_formats::esm::{
    eval_conditions_with_esm, strip_dialogue_stage_tags, CompiledScript, EsmIndex, PackageRecord,
    PACK_TYPE_ACCOMPANY, PACK_TYPE_DIALOGUE, PACK_TYPE_EAT, PACK_TYPE_ESCORT,
    PACK_TYPE_FLEE_NOT_COMBAT, PACK_TYPE_FOLLOW, PACK_TYPE_GUARD, PACK_TYPE_PATROL,
    FurnitureKind, PACK_TYPE_SANDBOX, PACK_TYPE_SLEEP, PACK_TYPE_TRAVEL, PACK_TYPE_USE_ITEM_AT,
    PACK_TYPE_USE_WEAPON, PACK_TYPE_WANDER,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::navmesh::NavMeshGraph;
use crate::physics::{actor_capsule_dims, SpatialCollider};
use crate::portal::{CellPortalGraph, PortalHop, PortalNode};
use crate::rpg::{ActorAiState, ActorRuntime, RpgState};
use crate::scene::{Scene, SceneMarker};
use crate::script::PLAYER_REF_ID;

/// `PSDT` day filters apply to the day a shift *starts*, including overnight shifts.
fn schedule_matches(pack: &PackageRecord, actor: u32, hour: f32, esm: &EsmIndex, rpg: &RpgState) -> bool {
    let mut schedule = pack.schedule;
    if let Some(&duration) =
        rpg.pack_duration_overrides.get(&actor).or_else(|| rpg.pack_duration_overrides.get(&pack.form_id))
    {
        schedule.duration = duration.clamp(0, 24) as u8;
    }
    if !schedule.is_active_at_hour(hour) {
        return false;
    }
    if schedule.day_of_week < 0 && schedule.month < 0 && schedule.date == 0 {
        return true;
    }
    let mut date = rpg.game_date(esm);
    if schedule.duration > 0 && hour.rem_euclid(24.0) < schedule.hour as f32 {
        date = date.previous();
    }
    // Same Sunday-based epoch as GetDayOfWeek in the script VM.
    let weekday = date.days_passed.rem_euclid(7) as i8;
    let matches_day = match schedule.day_of_week {
        -1 => true,
        7 => (1..=5).contains(&weekday),
        8 => matches!(weekday, 0 | 6),
        9 => matches!(weekday, 1 | 3 | 5),
        10 => matches!(weekday, 2 | 4),
        d => d == weekday,
    };
    matches_day
        && (schedule.month < 0 || schedule.month as i32 == date.month)
        && (schedule.date == 0 || schedule.date as i32 == date.day)
}

pub(crate) const SCRIPT_PACKAGE_SLOT: u16 = 0xFF10;

pub(crate) fn script_package(rpg: &RpgState, actor: u32) -> Option<u32> {
    rpg.script_locals.get(&(actor, SCRIPT_PACKAGE_SLOT)).map(|&id| id as u32).filter(|&id| id != 0)
}

/// Live actors and offscreen waits use the same ordered, inherited PKID stack.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scheduled_package<'a>(
    esm: &'a EsmIndex,
    rpg: &RpgState,
    hour: f32,
    actor: u32,
    base: u32,
    race: Option<u32>,
    creature: bool,
    cell: Option<u32>,
    override_id: Option<u32>,
) -> Option<&'a PackageRecord> {
    if let Some(pack) =
        override_id.or_else(|| script_package(rpg, actor)).and_then(|id| esm.packages.get(&id))
    {
        return Some(pack);
    }
    let ids = esm.resolve_actor_packages(base, creature);
    let mut context = None;
    ids.iter().filter_map(|id| esm.packages.get(id)).find(|pack| {
        if !schedule_matches(pack, actor, hour, esm, rpg) {
            return false;
        }
        pack.conditions.is_empty()
            || eval_conditions_with_esm(
                &pack.conditions,
                context.get_or_insert_with(|| {
                    let mut ctx = rpg.build_condition_context_for_actor(esm, base, race, creature, cell);
                    ctx.speaker_ref_id = actor;
                    ctx.current_hour = Some(hour.rem_euclid(24.0));
                    ctx
                }),
                esm,
            )
    })
}

/// Wrap an angle in radians to `[-PI, PI]`.
#[inline]
pub fn wrap_angle_rad(angle: f32) -> f32 {
    let mut diff = angle % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    diff
}

/// Canonical unit world XY forward direction `(fx, fy)` for an actor at `yaw_rad`.
/// Creatures face local `+Y` (`(sin(yaw), cos(yaw))`); humanoid skeletons face local `-X`
/// (`(-cos(yaw), sin(yaw))`) under `Mat3::from_refr_euler(0, 0, yaw)`.
#[inline]
pub fn actor_forward_xy(yaw_rad: f32, is_creature: bool) -> (f32, f32) {
    let (s, c) = yaw_rad.sin_cos();
    if is_creature {
        (s, c)
    } else {
        (-c, s)
    }
}

/// Canonical unit world XY right direction `(rx, ry)` (`forward x +Z`) for an actor at `yaw_rad`.
#[inline]
pub fn actor_right_xy(yaw_rad: f32, is_creature: bool) -> (f32, f32) {
    let (fx, fy) = actor_forward_xy(yaw_rad, is_creature);
    (fy, -fx)
}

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

/// Resolve world-space seating/sleeping/working position & heading for furniture `fid`,
/// applying its parsed `BSFurnitureMarker` offset & orientation when present (falling back to
/// `SceneMarker::pos` / `rot_z`).
fn resolve_furniture_slot(
    scene: &Scene,
    marker_by_id: &HashMap<u32, usize>,
    fid: u32,
    fallback_pos: Vec3,
) -> (Vec3, Option<f32>, FurnitureKind) {
    if let Some(furn) = scene.furniture.iter().find(|f| f.form_id == fid) {
        if let Some(fm) = furn.markers.first() {
            let (s, c) = furn.rot_z.sin_cos();
            // REFR Euler rot_z rotates CW around +Z (`Mat3::from_refr_euler`).
            let world_off = Vec3::new(
                fm.offset.x * c + fm.offset.y * s,
                -fm.offset.x * s + fm.offset.y * c,
                fm.offset.z,
            );
            return (
                furn.pos.add(world_off),
                Some(furn.rot_z + fm.orientation_rad),
                furn.kind,
            );
        }
        return (furn.pos, Some(furn.rot_z), furn.kind);
    }
    if let Some(&mi) = marker_by_id.get(&fid) {
        let m = &scene.markers[mi];
        return (m.pos, Some(m.rot_z), m.furniture_kind);
    }
    (fallback_pos, None, FurnitureKind::Chair)
}

/// Smoothly rotate `current` yaw toward `target` yaw by at most `max_delta` radians.
#[inline]
pub fn slerp_yaw_rad(current: f32, target: f32, max_delta: f32) -> f32 {
    let diff = wrap_angle_rad(target - current);
    if diff.abs() <= max_delta {
        target
    } else {
        current + diff.signum() * max_delta
    }
}

/// Direct an actor's head (and optionally root body when idle and `|rel_yaw| > 42°`) toward
/// `target_eye_pos`. Never modifies root `rt.yaw_rad` while dead/inactive or while in
/// `Walk | Follow | Chase | Attack | Sit`.
pub fn apply_actor_gaze_toward(
    rt: &mut ActorRuntime,
    actor: &ActorInstance,
    target_eye_pos: Vec3,
    dt: f32,
    pivot_rate: f32,
) {
    if !rt.is_alive_active() {
        rt.target_head_yaw_rad = 0.0;
        rt.target_head_pitch_rad = 0.0;
        return;
    }
    let dx = target_eye_pos.x - rt.pos.x;
    let dy = target_eye_pos.y - rt.pos.y;
    let hdist = dx.hypot(dy);
    if hdist < 1e-2 {
        return;
    }
    let sc = if rt.scale_override.is_finite() && rt.scale_override > 0.1 {
        rt.scale_override.clamp(0.2, 4.0)
    } else {
        1.0
    };
    let eye_frac = if actor.is_creature { 0.68 } else { 0.86 };
    let eye_z = rt.pos.z + (actor.local_height * eye_frac).max(24.0) * sc;
    let dz = target_eye_pos.z - eye_z;

    let desired_yaw = actor_facing_yaw_rad(dx, dy, actor.is_creature);
    let mut rel_yaw = wrap_angle_rad(desired_yaw - rt.yaw_rad);
    let rel_pitch = dz.atan2(hdist);

    const MAX_HEAD_YAW: f32 = 0.96; // ~55 deg
    const MAX_HEAD_PITCH: f32 = 0.49; // ~28 deg
    const PIVOT_THRESHOLD: f32 = 0.733; // ~42 deg

    let body_locked = matches!(
        rt.state,
        ActorAiState::Walk
            | ActorAiState::Follow
            | ActorAiState::Chase
            | ActorAiState::Attack
            | ActorAiState::Sit
            | ActorAiState::Sleep
            | ActorAiState::Work
    );
    if !body_locked && rel_yaw.abs() > PIVOT_THRESHOLD && pivot_rate > 0.0 {
        let step = if dt > 0.0 { dt * pivot_rate } else { std::f32::consts::PI };
        let prev = rt.yaw_rad;
        rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, step);
        if (rt.yaw_rad - prev).abs() > 1e-5 {
            rt.update_aabb_public(actor);
        }
        rel_yaw = wrap_angle_rad(desired_yaw - rt.yaw_rad);
    }

    rt.target_head_yaw_rad = rel_yaw.clamp(-MAX_HEAD_YAW, MAX_HEAD_YAW);
    rt.target_head_pitch_rad = rel_pitch.clamp(-MAX_HEAD_PITCH, MAX_HEAD_PITCH);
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

/// PTDT distance 0 uses the existing ordinary dialogue reach.
pub(crate) fn dialogue_range(distance: i32) -> f32 {
    if distance > 0 { distance as f32 } else { 220.0 }
}

pub(crate) fn greeting_range(distance: i32) -> f32 {
    if distance > 60 { (distance as f32).clamp(130.0, 280.0) } else { 220.0 }
}

/// A missing explicit DIAL stays explicit and cannot fall back to GREETING.
pub(crate) fn specific_topic(esm: &EsmIndex, topic: Option<u32>) -> Option<u32> {
    topic.filter(|id| esm.dialogue().topics.get(id).is_none_or(|t| !t.edid.eq_ignore_ascii_case("GREETING")))
}

/// A zero-radius listener location can name a scripted `OnTrigger` volume
/// (e.g. Hidden Valley escort) or, when `PTDT` specifies distance 0, a pure
/// spatial `XPRM` dialogue zone (`script_id == 0`, e.g.
/// `VHDLegionLegateFinalTalkTrigger` in Power Plant 04).
/// Unrelated location markers, one-shot entry triggers, scriptless zones with
/// explicit `PTDT` approach distances, and older packages without PLD2 keep
/// their usual approach rules.
pub(crate) fn player_dialogue_area(
    pack: &PackageRecord, scene: &Scene, esm: &EsmIndex, rpg: &RpgState, player: Vec3,
) -> Option<bool> {
    let target = pack
        .target
        .filter(|t| t.target_type == 0 && t.target_id == PLAYER_REF_ID)?;
    let area = esm.dialogue_target_locations.get(&pack.form_id)?;
    if area.loc_type != 0 || area.loc_id == 0 || area.radius != 0 { return None; }
    let trigger = scene.triggers.iter().find(|tv| tv.form_id == area.loc_id)?;
    if trigger.script_id == 0 {
        if target.count_or_dist != 0 {
            return None;
        }
    } else {
        let program = esm.scripts.get(&trigger.script_id)?;
        if !crate::script::has_event_block(&program.bytecode, crate::script::BLOCK_ON_TRIGGER) {
            return None;
        }
    }
    Some(rpg.is_ref_enabled(esm, trigger.form_id) && !rpg.destroyed_refs.contains(&trigger.form_id)
        && trigger.contains_actor(player))
}

/// Effective dialogue reach for a `PACK_TYPE_DIALOGUE` package. When `PTDT`
/// specifies distance 0 and `PLD2` names a pure spatial `XPRM` zone (`script_id == 0`)
/// containing both the speaker and the player, the authored zone itself bounds
/// the conversation instead of clamping to the 220u default radius.
pub(crate) fn dialogue_range_for_package(
    pack: &PackageRecord,
    distance: i32,
    speaker: Vec3,
    listener: Vec3,
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &RpgState,
) -> f32 {
    let base = dialogue_range(distance);
    if distance == 0
        && pack
            .target
            .is_some_and(|t| t.target_type == 0 && t.target_id == PLAYER_REF_ID)
    {
        if let Some(area) = esm.dialogue_target_locations.get(&pack.form_id) {
            if area.loc_type == 0 && area.loc_id != 0 && area.radius == 0 {
                if let Some(tv) = scene
                    .triggers
                    .iter()
                    .find(|tv| tv.form_id == area.loc_id && tv.script_id == 0)
                {
                    if rpg.is_ref_enabled(esm, tv.form_id)
                        && !rpg.destroyed_refs.contains(&tv.form_id)
                        && tv.contains_actor(speaker)
                        && tv.contains_actor(listener)
                    {
                        return listener.sub(speaker).length().max(base);
                    }
                }
            }
        }
    }
    base
}

/// Generic ForceGreet event emitted by `PACK_TYPE_DIALOGUE` once an NPC reaches talk range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForceGreetEvent {
    pub actor_idx: usize,
    pub actor_form_id: u32,
    pub pack_id: u32,
}

/// Package lifecycle `POBA` (`OnBegin`) / `POEA` (`OnEnd`) compiled script event.
#[derive(Clone, Debug)]
pub struct PackageScriptEvent {
    pub actor_ref_id: u32,
    pub actor_base_id: u32,
    pub script: CompiledScript,
}

/// Actor `SCRI` `Begin OnPackageStart` / `OnPackageDone` / `OnPackageEnd` / `OnPackageChange` lifecycle kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageLifecycleKind {
    Start,
    Done,
    End,
    Change,
}

/// Lifecycle notification emitted when an actor starts, finishes, or leaves a Radiant AI `PACK`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageLifecycleEvent {
    pub actor_ref_id: u32,
    pub actor_base_id: u32,
    pub pack_id: u32,
    pub kind: PackageLifecycleKind,
}

/// Generic cross-cell portal transition emitted when an NPC reaches an `XTEL` door on foot!
#[derive(Clone, Debug)]
pub struct PortalTransitionEvent {
    pub actor_idx: usize,
    pub actor_ref_id: u32,
    pub actor_base_id: u32,
    pub is_creature: bool,
    pub edid: String,
    pub door_ref_id: u32,
    pub door_pos: Vec3,
    pub dest_cell_id: u32,
    pub dest_cell_name: String,
    pub dest_world_edid: String,
    pub dest_pos: Vec3,
    pub dest_yaw_rad: f32,
    pub active_pack_id: Option<u32>,
    pub is_following_player: bool,
    pub hp: f32,
    pub door_sound_path: Option<String>,
}

/// A placed patrol marker was reached by this actor. Executed after PACK
/// startup in the actor's context, before the next movement decision.
#[derive(Clone, Copy, Debug)]
pub struct PatrolArrival {
    pub actor_ref_id: u32,
    pub actor_base_id: u32,
    pub marker_ref_id: u32,
}

/// A `PACK_TYPE_USE_WEAPON` (type 16) package reached its firing position and fired at its
/// authored `PTD2` actor target (e.g., Legion Assassin Sniper / NCR Sharpshooter on Hoover Dam).
#[derive(Clone, Copy, Debug)]
pub struct UseWeaponHitEvent {
    pub shooter_ref_id: u32,
    pub shooter_base_id: u32,
    pub target_ref_id: u32,
    pub pack_id: u32,
}

/// Output events emitted from a single `RadiantAiState::step` call.
#[derive(Clone, Debug, Default)]
pub struct RadiantTickEvents {
    pub barks: Vec<AmbientBarkEvent>,
    pub force_greets: Vec<ForceGreetEvent>,
    /// Topic-specific conversations, scripted greetings and Say To await a matching INFO.
    pub dialogue_packages: Vec<ForceGreetEvent>,
    pub package_scripts: Vec<PackageScriptEvent>,
    pub patrol_arrivals: Vec<PatrolArrival>,
    /// Scripted `PACK_TYPE_USE_WEAPON` hits dispatched to `OnHit` by the director.
    pub use_weapon_hits: Vec<UseWeaponHitEvent>,
    /// Actor `SCRI` package lifecycle transitions (`OnPackageStart`, `OnPackageDone`, `OnPackageEnd`, `OnPackageChange`).
    pub package_lifecycle: Vec<PackageLifecycleEvent>,
    /// `Must Complete` `AddScriptPackage` overrides popped on route completion so the
    /// director clears `SCRIPT_PACKAGE_SLOT` before running `POEA`/`OnPackageDone`.
    pub completed_script_packages: Vec<(u32, u32)>,
    /// Cross-cell `XTEL` door crossings executed by Radiant AI NPCs walking out of the current scene.
    pub portal_transitions: Vec<PortalTransitionEvent>,
    /// Furniture occupancy updates `(actor_ref_id, Option<furniture_ref_id>)` for `IsCurrentFurnitureRef`.
    pub furniture_updates: Vec<(u32, Option<u32>)>,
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
    /// Anchor for PLDT Near Current Location, captured when the package starts.
    package_origin: Vec3,
    active_pack_id: Option<u32>,
    active_pack_edid: String,
    active_pack_type: u8,
    path: Vec<Vec3>,
    path_idx: usize,
    detour_len: usize,
    goal_pos: Option<Vec3>,
    repath_timer: f32,
    pause_timer: f32,
    stuck_timer: f32,
    last_progress_pos: Vec3,
    patrol_chain: Vec<usize>,
    patrol_cursor: usize,
    patrol_dwell: Option<f32>,
    claimed_furniture_idx: Option<usize>,
    seated_furniture_ref_id: Option<u32>,
    is_seated: bool,
    waiting_for_player: bool,
    /// Continuous gaze target set by `Look` (`0x105C`), cleared by `StopLook` (`0x105D`).
    look_target_ref_id: Option<u32>,
    bark_cooldown: f32,
    was_near_player: bool,
    forcegreet_done: bool,
    pack_done_emitted: bool,
    /// An INFO or OnPackageDone callback may deliberately grant the same ID again.
    restart_dialogue: bool,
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
            package_origin: initial_pos,
            active_pack_id: None,
            active_pack_edid: String::new(),
            active_pack_type: PACK_TYPE_SANDBOX,
            path: Vec::new(),
            path_idx: 0,
            detour_len: 0,
            goal_pos: None,
            repath_timer: 0.0,
            pause_timer: stagger,
            stuck_timer: 0.0,
            last_progress_pos: initial_pos,
            patrol_chain: Vec::new(),
            patrol_cursor: 0,
            patrol_dwell: None,
            claimed_furniture_idx: None,
            seated_furniture_ref_id: None,
            is_seated: false,
            waiting_for_player: false,
            look_target_ref_id: None,
            bark_cooldown: 0.0,
            was_near_player: false,
            forcegreet_done: false,
            pack_done_emitted: false,
            restart_dialogue: false,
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

    /// Travel, escort and finite patrols finish on arrival or after the last dwell. POEA may
    /// change the condition that selects the next package, so waiting for a
    /// package switch would keep the completed package selected indefinitely.
    fn finish_route(
        &mut self,
        actor: &ActorInstance,
        package: Option<&PackageRecord>,
        events: &mut RadiantTickEvents,
    ) {
        let Some(pack) = package else { return };
        if self.pack_done_emitted {
            return;
        }
        self.pack_done_emitted = true;
        if matches!(
            pack.package_type,
            PACK_TYPE_TRAVEL | PACK_TYPE_ESCORT | PACK_TYPE_PATROL | PACK_TYPE_USE_WEAPON
        ) {
            if let Some(script) = &pack.on_end_script {
                events.package_scripts.push(PackageScriptEvent {
                    actor_ref_id: actor.form_id,
                    actor_base_id: actor.base_id,
                    script: script.clone(),
                });
            }
        }
        events.package_lifecycle.push(PackageLifecycleEvent {
            actor_ref_id: actor.form_id,
            actor_base_id: actor.base_id,
            pack_id: pack.form_id,
            kind: PackageLifecycleKind::Done,
        });
        // A `Must Complete` (`flags & 0x0004`) `AddScriptPackage` runs once to
        // completion and then pops off the override stack so the actor resumes its
        // scheduled `PKID` list (even if `evp` arrived before completion).
        if pack.flags & 0x0000_0004 != 0 && self.override_pack_id == Some(pack.form_id) {
            self.override_pack_id = None;
            events
                .completed_script_packages
                .push((actor.form_id, pack.form_id));
        }
    }

    fn clear_path(&mut self) {
        self.path.clear();
        self.path_idx = 0;
        self.detour_len = 0;
        self.goal_pos = None;
        self.stuck_timer = 0.0;
    }
}

/// Complete per-scene generic Bethesda Radiant AI + NavMesh controller.
#[derive(Clone, Debug, Default)]
pub struct RadiantAiState {
    pub navmesh: NavMeshGraph,
    pub portal_graph: Option<Arc<CellPortalGraph>>,
    marker_by_id: HashMap<u32, usize>,
    furniture_indices: Vec<usize>,
    patrol_indices: Vec<usize>,
    global_bark_cooldown: f32,
    actors: Vec<RadiantActorState>,
}

impl RadiantAiState {
    /// Build a `RadiantAiState` from a loaded `Scene`'s `NAVM` records, `SceneMarker`s, `XTEL` portals, and actors.
    pub fn new(scene: &Scene, esm: &EsmIndex) -> Self {
        let portal_graph = if !esm.door_portals.is_empty() {
            Some(Arc::new(CellPortalGraph::from_esm(esm)))
        } else {
            None
        };
        Self::new_with_portal_graph(scene, portal_graph)
    }

    /// Build a `RadiantAiState` reusing a prebuilt `CellPortalGraph` (zero rebuild cost across cell switches).
    pub fn new_with_portal_graph(scene: &Scene, portal_graph: Option<Arc<CellPortalGraph>>) -> Self {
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

        let actors = scene
            .actors
            .iter()
            .enumerate()
            .map(|(i, a)| RadiantActorState::new(i, a.form_id, a.transform.translation))
            .collect();

        Self {
            navmesh,
            portal_graph,
            marker_by_id,
            furniture_indices,
            patrol_indices,
            global_bark_cooldown: 0.0,
            actors,
        }
    }

    /// Milestone M12: register a Radiant AI slot for an actor appended at `idx` (`PlaceAtMe`).
    pub fn push_actor(&mut self, idx: usize, form_id: u32, pos: Vec3) {
        while self.actors.len() < idx {
            let i = self.actors.len();
            self.actors.push(RadiantActorState::new(i, 0, pos));
        }
        if self.actors.len() == idx {
            self.actors.push(RadiantActorState::new(idx, form_id, pos));
        }
    }

    /// Attach or override the `CellPortalGraph` used for cross-cell NPC portal walking.
    pub fn set_portal_graph(&mut self, graph: Arc<CellPortalGraph>) {
        self.portal_graph = Some(graph);
    }

    /// Set a script/quest-level override `PACK` FormID on an actor (highest priority, `AddScriptPackage`).
    pub fn set_override_package(&mut self, actor_idx: usize, pack_id: Option<u32>) {
        if let Some(st) = self.actors.get_mut(actor_idx) {
            if st.override_pack_id != pack_id {
                st.restart_dialogue = st.active_pack_type == PACK_TYPE_DIALOGUE && st.pack_done_emitted
                    && pack_id.is_some() && pack_id == st.active_pack_id;
                st.override_pack_id = pack_id;
                st.clear_path();
                st.pause_timer = 0.0;
                st.forcegreet_done = false;
            }
        }
    }

    /// Immediately force package re-evaluation on an actor (`EvaluatePackage` / `evp` / `ResetAI`).
    pub fn evaluate_package_now(&mut self, actor_idx: usize) {
        if let Some(st) = self.actors.get_mut(actor_idx) {
            st.clear_path();
            st.pause_timer = 0.0;
            st.forcegreet_done = false;
        }
    }

    /// Per GECK `EvaluatePackage` (`evp`) semantics, clear an `AddScriptPackage` override
    /// unless it carries `Must Complete` (`flags & 0x0004`) and has not yet completed.
    /// Returns `true` if a script-package override was cleared.
    pub fn evaluate_package_clear_script_override(
        &mut self,
        actor_idx: usize,
        script_pkg: Option<u32>,
        esm: &EsmIndex,
    ) -> bool {
        let mut cleared_override = false;
        if let Some(st) = self.actors.get_mut(actor_idx) {
            if let Some(pid) = st.override_pack_id.or(script_pkg) {
                let must_complete = esm
                    .packages
                    .get(&pid)
                    .is_some_and(|p| p.flags & 0x0000_0004 != 0);
                if !must_complete || st.pack_done_emitted {
                    st.override_pack_id = None;
                    cleared_override = true;
                }
            }
            st.clear_path();
            st.pause_timer = 0.0;
            st.forcegreet_done = false;
        }
        cleared_override
    }

    /// Reset movement and patrol progress after a script teleports an actor (`MoveTo` / `PositionCell`).
    pub fn on_actor_moved(&mut self, actor_idx: usize) {
        if let Some(st) = self.actors.get_mut(actor_idx) {
            st.clear_path();
            st.patrol_chain.clear();
            st.patrol_cursor = 0;
            st.patrol_dwell = None;
            st.pause_timer = 0.0;
            st.forcegreet_done = false;
        }
    }

    /// Set or clear an actor's continuous gaze target (`Look` / `StopLook`).
    pub fn set_look_target(&mut self, actor_idx: usize, target_ref_id: Option<u32>) {
        if let Some(st) = self.actors.get_mut(actor_idx) {
            st.look_target_ref_id = target_ref_id;
        }
    }

    /// Inspect an actor's current `Look` gaze target ref FormID (if any).
    pub fn look_target(&self, actor_idx: usize) -> Option<u32> {
        self.actors.get(actor_idx).and_then(|st| st.look_target_ref_id)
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
    ) -> (usize, RadiantTickEvents) {
        let mut changed = 0usize;
        let prev_packs: Vec<Option<u32>> = self.actors.iter().map(|a| a.active_pack_id).collect();
        for st in &mut self.actors {
            st.clear_path();
            st.pause_timer = 0.0;
            st.claimed_furniture_idx = None;
            st.seated_furniture_ref_id = None;
            st.is_seated = false;
        }
        let events = self.step(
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
        (changed, events)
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
        if self.navmesh.disabled_path_links != rpg.disabled_path_links
            || self.navmesh.disabled_navmeshes != rpg.disabled_navmeshes
        {
            self.navmesh.disabled_path_links.clone_from(&rpg.disabled_path_links);
            self.navmesh.disabled_navmeshes.clone_from(&rpg.disabled_navmeshes);
            for actor in &mut self.actors {
                actor.clear_path();
            }
        }

        if self.global_bark_cooldown > 0.0 {
            self.global_bark_cooldown = (self.global_bark_cooldown - dt).max(0.0);
        }

        // Snapshot current actor positions for Follow/Accompany/Look targets & furniture claims.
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
            let prev_seated_furn = self.actors[i].seated_furniture_ref_id;

            if self.actors[i].bark_cooldown > 0.0 {
                self.actors[i].bark_cooldown = (self.actors[i].bark_cooldown - dt).max(0.0);
            }

            if !rt.is_alive_active() {
                self.actors[i].claimed_furniture_idx = None;
                self.actors[i].seated_furniture_ref_id = None;
                self.actors[i].is_seated = false;
                rt.current_furniture_ref_id = None;
                if prev_seated_furn.is_some() {
                    events.furniture_updates.push((actor.form_id, None));
                }
                continue;
            }

            // Skip hostile / active combat actors (combat AI in `step_actors_ai` owns them).
            if rt.hostile || matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack) {
                self.actors[i].claimed_furniture_idx = None;
                self.actors[i].seated_furniture_ref_id = None;
                self.actors[i].is_seated = false;
                self.actors[i].waiting_for_player = false;
                rt.current_furniture_ref_id = None;
                if prev_seated_furn.is_some() {
                    events.furniture_updates.push((actor.form_id, None));
                }
                continue;
            }

            // Freeze locomotion for the actor currently speaking in full-screen dialogue.
            if dialogue_actor_idx == Some(i) {
                if !self.actors[i].is_seated {
                    rt.state = ActorAiState::Idle;
                }
                self.actors[i].waiting_for_player = false;
                continue;
            }

            let dist_to_player = horiz_dist(rt.pos, player_foot_pos);

            // Waiting companions do not resume their ordinary sandbox or follow package.
            let companion = rpg.companions.get(actor.form_id);
            if rt.unconscious_timer > 0.0 || companion.is_some_and(|c| c.stance_wait || c.is_unconscious()) {
                self.actors[i].clear_path();
                rt.state = ActorAiState::Idle;
                continue;
            }
            if companion.is_some() || rpg.script_locals.contains_key(&(actor.form_id, 0xFF17)) {
                rt.following_player = rpg.follows_player(actor.form_id);
            }
            if rt.following_player && self.override_package(i).is_none()
                && script_package(rpg, actor.form_id).is_none()
            {
                self.actors[i].active_pack_id = None;
                self.actors[i].active_pack_type = PACK_TYPE_FOLLOW;
                self.actors[i].active_pack_edid = "CompanionFollow".to_string();
                self.actors[i].is_seated = false;
                self.actors[i].seated_furniture_ref_id = None;
                self.actors[i].claimed_furniture_idx = None;
                rt.current_furniture_ref_id = None;
                self.step_follow_target(
                    i,
                    dt,
                    player_foot_pos,
                    companion.map_or(155.0, |c| c.follow_distance_units()),
                    companion.map_or(225.0, |c| c.follow_distance_units() + 70.0),
                    actor,
                    rt,
                    &scene.collider,
                );
                if prev_seated_furn.is_some() {
                    events.furniture_updates.push((actor.form_id, None));
                }
                continue;
            }

            // 2. Evaluate generic `PACK` stack from ESM (`override_pack_id` -> `PKID` list via `CTDA`!)
            let chosen_pack = self.select_active_package(i, game_hour, actor, scene, esm, rpg);

            let (pack_id, pack_edid, pack_type, loc_ref_id, loc_radius, target_ref_id, target_dist) =
                if let Some(pack) = chosen_pack {
                    (
                        Some(pack.form_id),
                        pack.edid.clone(),
                        pack.package_type,
                        pack.location.as_ref().map(|l| l.loc_id),
                        pack.location.as_ref().map(|l| l.radius).unwrap_or(420),
                        pack.target.as_ref().map(|t| t.target_id),
                        pack.target.as_ref().map(|t| t.count_or_dist).unwrap_or(0),
                    )
                } else {
                    (
                        None,
                        "DefaultSandbox".to_string(),
                        PACK_TYPE_SANDBOX,
                        None,
                        340,
                        None,
                        0,
                    )
                };

            let restart = std::mem::take(&mut self.actors[i].restart_dialogue);
            if restart || self.actors[i].active_pack_id != pack_id || self.actors[i].active_pack_type != pack_type {
                // Emit `POEA` (OnEnd) + `OnPackageEnd`/`OnPackageChange` for previous package
                // and `POBA` (OnBegin) + `OnPackageStart` for new package!
                if let Some(old_pid) = self.actors[i].active_pack_id {
                    if let Some(old_pack) = esm.packages.get(&old_pid) {
                        let ended_at_arrival = self.actors[i].pack_done_emitted
                            && matches!(old_pack.package_type, PACK_TYPE_TRAVEL | PACK_TYPE_ESCORT | PACK_TYPE_PATROL);
                        if let Some(sc) = old_pack.on_end_script.as_ref().filter(|_| !ended_at_arrival) {
                            events.package_scripts.push(PackageScriptEvent {
                                actor_ref_id: actor.form_id,
                                actor_base_id: actor.base_id,
                                script: sc.clone(),
                            });
                        }
                    }
                    // A completed package has already dispatched SCDA block 0x10.
                    // End and Done are aliases. POEA above is a separate script.
                    if !self.actors[i].pack_done_emitted {
                        events.package_lifecycle.push(PackageLifecycleEvent {
                            actor_ref_id: actor.form_id,
                            actor_base_id: actor.base_id,
                            pack_id: old_pid,
                            kind: PackageLifecycleKind::End,
                        });
                        events.package_lifecycle.push(PackageLifecycleEvent {
                            actor_ref_id: actor.form_id,
                            actor_base_id: actor.base_id,
                            pack_id: old_pid,
                            kind: PackageLifecycleKind::Change,
                        });
                    }
                }
                if let Some(new_pid) = pack_id {
                    if let Some(new_pack) = esm.packages.get(&new_pid) {
                        if let Some(sc) = &new_pack.on_begin_script {
                            events.package_scripts.push(PackageScriptEvent {
                                actor_ref_id: actor.form_id,
                                actor_base_id: actor.base_id,
                                script: sc.clone(),
                            });
                        }
                    }
                    events.package_lifecycle.push(PackageLifecycleEvent {
                        actor_ref_id: actor.form_id,
                        actor_base_id: actor.base_id,
                        pack_id: new_pid,
                        kind: PackageLifecycleKind::Start,
                    });
                }
                self.actors[i].package_origin = rt.pos;
                self.actors[i].active_pack_id = pack_id;
                self.actors[i].active_pack_edid = pack_edid;
                self.actors[i].active_pack_type = pack_type;
                self.actors[i].clear_path();
                self.actors[i].waiting_for_player = false;
                self.actors[i].forcegreet_done = false;
                self.actors[i].pack_done_emitted = false;
                self.actors[i].patrol_chain.clear();
                self.actors[i].patrol_cursor = 0;
                self.actors[i].patrol_dwell = None;
                self.actors[i].is_seated = false;
                self.actors[i].seated_furniture_ref_id = None;
                self.actors[i].claimed_furniture_idx = None;
            }

            // 2b. Generic Cross-Cell Portal Navigation: if the active `PACK`'s target resolves to a
            //     DIFFERENT cell reachable via `CellPortalGraph`, walk along `NAVM` straight to the
            //     first hop's `XTEL` door (`dist <= 65u`), exit the current scene, and emit
            //     `PortalTransitionEvent` so `WorldActorRegistry` persists the actor in the destination!
            if let Some(pack) = chosen_pack {
                if let Some(hop) = self.resolve_cross_cell_first_hop(
                    pack,
                    actor,
                    scene,
                    rt.pos,
                    &actor_positions,
                    esm,
                    rpg,
                ) {
                    if !self.navmesh.is_path_link_enabled(hop.door_ref_id)
                        || !hop.available_for_actor(actor.form_id, actor.base_id, scene, esm, rpg)
                    {
                        self.actors[i].clear_path();
                        rt.state = ActorAiState::Idle;
                        continue;
                    }
                    let scene_door = scene.doors.iter().find(|d| d.form_id == hop.door_ref_id);
                    let door_goal = scene_door
                        .map(|d| Self::door_approach_pos(d, scene))
                        .unwrap_or(hop.door_pos);
                    let door_sound = scene_door.and_then(|d| d.open_sound_path.clone());
                    let walk_speed = if pack_type == PACK_TYPE_FLEE_NOT_COMBAT {
                        148.0
                    } else {
                        118.0
                    };
                    let arrived = self.step_travel_or_escort(
                        i,
                        dt,
                        door_goal,
                        false,
                        player_foot_pos,
                        walk_speed,
                        65.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                    let door_z_ok = scene_door.is_some_and(|d| {
                        rt.pos.z >= d.aabb.min.z - 96.0 && rt.pos.z <= d.aabb.max.z + 96.0
                    }) || (rt.pos.z - door_goal.z).abs() <= 96.0;
                    if (arrived || horiz_dist(rt.pos, door_goal) <= 65.0) && door_z_ok {
                        self.actors[i].clear_path();
                        self.actors[i].is_seated = false;
                        self.actors[i].seated_furniture_ref_id = None;
                        self.actors[i].claimed_furniture_idx = None;
                        rt.current_furniture_ref_id = None;
                        let same_node = PortalNode::from_scene(scene, esm) == Some(hop.to_node);
                        if same_node {
                            rt.pos = hop.dest_pos;
                            rt.yaw_rad = hop.dest_yaw_rad;
                            rt.state = ActorAiState::Idle;
                            rt.update_aabb_public(actor);
                        } else {
                            rt.state = ActorAiState::Inactive;
                        }
                        events.portal_transitions.push(PortalTransitionEvent {
                            actor_idx: i,
                            actor_ref_id: actor.form_id,
                            actor_base_id: actor.base_id,
                            is_creature: actor.is_creature,
                            edid: actor.edid.clone(),
                            door_ref_id: hop.door_ref_id,
                            door_pos: door_goal,
                            dest_cell_id: hop.dest_cell_id,
                            dest_cell_name: hop.dest_cell_name,
                            dest_world_edid: hop.dest_world_edid,
                            dest_pos: hop.dest_pos,
                            dest_yaw_rad: hop.dest_yaw_rad,
                            active_pack_id: self.actors[i].override_pack_id,
                            is_following_player: rt.following_player,
                            hp: rt.hp.max(1.0),
                            door_sound_path: door_sound,
                        });
                        if prev_seated_furn.is_some() {
                            events.furniture_updates.push((actor.form_id, None));
                        }
                    }
                    continue;
                }
            }

            // Ordinary greetings retain their existing approach and range.
            let dialogue = chosen_pack.filter(|p| p.package_type == PACK_TYPE_DIALOGUE)
                .and_then(|p| Some((p, *esm.package_dialogues.get(&p.form_id)?)))
                .filter(|(p, d)| d.say_to || specific_topic(esm, d.topic).is_some()
                    || player_dialogue_area(p, scene, esm, rpg, player_foot_pos).is_some());
            match pack_type {
                PACK_TYPE_PATROL => {
                    if let Some(pack) = chosen_pack {
                        self.step_patrol(i, dt, pack, actor, rt, scene, esm, rpg, &mut events);
                    }
                }
                PACK_TYPE_USE_WEAPON => {
                    if let Some(pack) = chosen_pack {
                        let dest = if pack.location.is_some_and(|l| l.loc_type == 2) {
                            self.actors[i].package_origin
                        } else {
                            self.resolve_ref_position(loc_ref_id, &actor_positions, scene)
                                .or_else(|| Self::persistent_travel_goal(pack, scene, esm))
                                .unwrap_or(rt.pos)
                        };
                        let arrived = self.step_travel_or_escort(
                            i,
                            dt,
                            dest,
                            false,
                            player_foot_pos,
                            120.0,
                            48.0,
                            actor,
                            rt,
                            &scene.collider,
                        );
                        if arrived && !self.actors[i].pack_done_emitted {
                            if let Some(target) = pack
                                .target
                                .filter(|t| t.target_type == 0 && t.target_id != 0 && t.target_id != PLAYER_REF_ID)
                            {
                                if let Some(tpos) = self.resolve_ref_position(Some(target.target_id), &actor_positions, scene) {
                                    rt.yaw_rad = actor_facing_yaw_rad(
                                        tpos.x - rt.pos.x,
                                        tpos.y - rt.pos.y,
                                        actor.is_creature,
                                    );
                                    rt.update_aabb_public(actor);
                                }
                                events.use_weapon_hits.push(UseWeaponHitEvent {
                                    shooter_ref_id: actor.form_id,
                                    shooter_base_id: actor.base_id,
                                    target_ref_id: target.target_id,
                                    pack_id: pack.form_id,
                                });
                            }
                            self.actors[i].finish_route(actor, Some(pack), &mut events);
                        }
                    }
                }
                PACK_TYPE_TRAVEL | PACK_TYPE_GUARD | PACK_TYPE_USE_ITEM_AT => {
                    let target_furn_id = loc_ref_id
                        .filter(|&id| self.is_furniture_ref(id, scene))
                        .or_else(|| target_ref_id.filter(|&id| self.is_furniture_ref(id, scene)));
                    let dest = if chosen_pack.and_then(|p| p.location).is_some_and(|l| l.loc_type == 2) {
                        // Near Current Location stays with the actor when the package
                        // starts. Near Editor Location uses the original home instead.
                        self.actors[i].package_origin
                    } else {
                        self.resolve_ref_position(loc_ref_id, &actor_positions, scene)
                            .or_else(|| chosen_pack.and_then(|p| Self::persistent_travel_goal(p, scene, esm)))
                            .or_else(|| self.resolve_ref_position(target_ref_id, &actor_positions, scene))
                            .unwrap_or(rt.home_pos)
                    };
                    // Furniture meshes carry solid Havok/visual collision & NavMesh carve-outs,
                    // so Gamebryo actors enter furniture markers from ~92u in front of the seat.
                    // Travel packages with an authored `PLDT` radius (`radius > 0`, e.g. 256u
                    // around another actor) complete once within that radius on the same floor.
                    let loc_radius = chosen_pack
                        .and_then(|p| p.location)
                        .filter(|l| l.loc_type == 0 && l.radius > 0)
                        .map_or(0.0, |l| l.radius as f32);
                    let arrive_dist = if target_furn_id.is_some() {
                        92.0
                    } else {
                        36.0_f32.max(loc_radius)
                    };
                    let arrived = self.step_travel_or_escort(
                        i,
                        dt,
                        dest,
                        false,
                        player_foot_pos,
                        120.0,
                        arrive_dist,
                        actor,
                        rt,
                        &scene.collider,
                    );
                    if arrived {
                        self.actors[i].finish_route(actor, chosen_pack, &mut events);
                        if let Some(fid) = target_furn_id {
                            self.actors[i].is_seated = true;
                            self.actors[i].seated_furniture_ref_id = Some(fid);
                            let (fpos, frot, fkind) = resolve_furniture_slot(scene, &self.marker_by_id, fid, dest);
                            rt.pos = fpos;
                            rt.state = if fkind.is_bed() {
                                ActorAiState::Sleep
                            } else if pack_type == PACK_TYPE_USE_ITEM_AT
                                && fkind == FurnitureKind::Other
                            {
                                ActorAiState::Work
                            } else {
                                ActorAiState::Sit
                            };
                            if let Some(rz) = frot {
                                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, rz, dt * 5.0);
                            }
                            rt.update_aabb_public(actor);
                        } else {
                            self.actors[i].is_seated = false;
                            self.actors[i].seated_furniture_ref_id = None;
                        }
                    } else {
                        self.actors[i].is_seated = false;
                        self.actors[i].seated_furniture_ref_id = None;
                    }
                }
                PACK_TYPE_ESCORT => {
                    let dest = self
                        .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                        .or_else(|| chosen_pack.and_then(|p| Self::persistent_travel_goal(p, scene, esm)))
                        .or_else(|| self.resolve_ref_position(target_ref_id, &actor_positions, scene))
                        .unwrap_or(rt.home_pos);
                    let arrived = self.step_travel_or_escort(
                        i,
                        dt,
                        dest,
                        true,
                        player_foot_pos,
                        120.0,
                        36.0,
                        actor,
                        rt,
                        &scene.collider,
                    );
                    if arrived {
                        self.actors[i].finish_route(actor, chosen_pack, &mut events);
                    }
                }
                PACK_TYPE_DIALOGUE if dialogue.is_some() => {
                    let (pack, data) = dialogue.unwrap();
                    self.step_package_dialogue(i, dt, pack, data, actor, rt, &actor_positions,
                        player_foot_pos, scene, esm, rpg, &mut events);
                }
                PACK_TYPE_DIALOGUE => {
                    // A missing NPC target or an old pack lacking PKDD cannot
                    // turn an NPC-to-NPC conversation into a greeting to the PC.
                    if chosen_pack.and_then(|p| p.target).is_some_and(|t| t.target_type != 0 || t.target_id != PLAYER_REF_ID) {
                        rt.state = ActorAiState::Idle;
                        continue;
                    }
                    // Generic Bethesda ForceGreet (`PACK_TYPE_DIALOGUE`): walk to the player/marker
                    // and emit `ForceGreetEvent` once within talk radius!
                    let greet_range = greeting_range(target_dist);
                    if !self.actors[i].forcegreet_done {
                        if dist_to_player <= greet_range {
                            self.actors[i].clear_path();
                            rt.state = ActorAiState::Idle;
                            let yaw = actor_facing_yaw_rad(
                                player_foot_pos.x - rt.pos.x,
                                player_foot_pos.y - rt.pos.y,
                                actor.is_creature,
                            );
                            rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, yaw, dt * 6.0);
                            if let Some(pid) = pack_id {
                                let event = ForceGreetEvent { actor_idx: i, actor_form_id: actor.form_id, pack_id: pid };
                                // Scripted greetings also wait for a valid INFO and an
                                // available menu. Scheduled PKID and legacy packs keep
                                // their ordinary ForceGreet behavior.
                                if target_ref_id == Some(PLAYER_REF_ID) && esm.package_dialogues.contains_key(&pid)
                                    && self.is_override(i, actor.form_id, pid, rpg) {
                                    events.dialogue_packages.push(event);
                                } else {
                                    self.actors[i].forcegreet_done = true;
                                    events.force_greets.push(event);
                                    if !self.actors[i].pack_done_emitted {
                                        self.actors[i].pack_done_emitted = true;
                                        events.package_lifecycle.push(PackageLifecycleEvent {
                                            actor_ref_id: actor.form_id,
                                            actor_base_id: actor.base_id,
                                            pack_id: pid,
                                            kind: PackageLifecycleKind::Done,
                                        });
                                    }
                                }
                            }
                        } else if dist_to_player < 950.0
                            || (loc_ref_id.is_none()
                                && target_ref_id == Some(PLAYER_REF_ID)
                                && dist_to_player < 3200.0)
                        {
                            self.step_travel_or_escort(
                                i,
                                dt,
                                player_foot_pos,
                                false,
                                player_foot_pos,
                                125.0,
                                36.0,
                                actor,
                                rt,
                                &scene.collider,
                            );
                        } else {
                            let dest = self
                                .resolve_ref_position(loc_ref_id, &actor_positions, scene)
                                .or_else(|| chosen_pack.and_then(|p| Self::persistent_travel_goal(p, scene, esm)))
                                .unwrap_or(rt.home_pos);
                            self.step_travel_or_escort(
                                i,
                                dt,
                                dest,
                                false,
                                player_foot_pos,
                                115.0,
                                36.0,
                                actor,
                                rt,
                                &scene.collider,
                            );
                        }
                    } else {
                        rt.state = ActorAiState::Idle;
                    }
                }
                PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY => {
                    // An unloaded target is not the player. Only an explicit player
                    // reference (or player base form) grants a player-follow package.
                    let target = chosen_pack.and_then(|p| p.target);
                    let follow_pos = target.and_then(|t| match (t.target_type, t.target_id) {
                        (0, PLAYER_REF_ID) | (1, crate::polish::PLAYER_BASE_ID) => Some(player_foot_pos),
                        (kind @ (0 | 1), id) if id != 0 => actor_positions.iter()
                            .find(|&&(rid, bid, _, alive)| alive && rid != actor.form_id
                                && if kind == 0 { rid == id } else { bid == id })
                            .map(|t| t.2),
                        _ => None,
                    });
                    let Some(follow_pos) = follow_pos else {
                        self.actors[i].clear_path();
                        rt.state = ActorAiState::Idle;
                        continue;
                    };
                    let spacing = if target_dist > 0 { target_dist as f32 } else { 140.0 };
                    self.step_follow_target(
                        i,
                        dt,
                        follow_pos,
                        spacing,
                        spacing + 90.0,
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
                            // No flee location: run for the nearest door.
                            scene
                                .doors
                                .iter()
                                .min_by(|x, y| {
                                    let dx = x.aabb.center().sub(rt.pos).length_sq();
                                    let dy = y.aabb.center().sub(rt.pos).length_sq();
                                    dx.partial_cmp(&dy).unwrap_or(std::cmp::Ordering::Equal)
                                })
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
                        36.0,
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

            // Sync actor's occupied furniture ref into `ActorRuntime` & tick events (for `IsCurrentFurnitureRef`)
            let cur_seated_furn = self.actors[i].seated_furniture_ref_id;
            rt.current_furniture_ref_id = cur_seated_furn;
            if cur_seated_furn != prev_seated_furn {
                events.furniture_updates.push((actor.form_id, cur_seated_furn));
            }

            // 4. Continuous gaze tracking (`Look` target takes priority, else near-player head tracking).
            // Never twists root body yaw while walking/chasing/seated; tracks via clamped head/neck/spine2 yaw+pitch.
            rt.target_head_yaw_rad = 0.0;
            rt.target_head_pitch_rad = 0.0;
            let player_eye_pos =
                Vec3::new(player_foot_pos.x, player_foot_pos.y, player_foot_pos.z + 104.0);
            if let Some(look_id) = self.actors[i].look_target_ref_id {
                let look_eye = if look_id == PLAYER_REF_ID {
                    Some(player_eye_pos)
                } else {
                    self.resolve_ref_position(Some(look_id), &actor_positions, scene)
                        .map(|lp| {
                            let h = scene
                                .actors
                                .iter()
                                .find(|a| a.form_id == look_id)
                                .map(|a| a.local_height * if a.is_creature { 0.68 } else { 0.86 })
                                .unwrap_or(64.0);
                            Vec3::new(lp.x, lp.y, lp.z + h)
                        })
                };
                if let Some(lp) = look_eye {
                    apply_actor_gaze_toward(rt, actor, lp, dt, 5.2);
                }
            } else if dist_to_player <= 350.0
                && !matches!(
                    rt.state,
                    ActorAiState::Walk
                        | ActorAiState::Follow
                        | ActorAiState::Chase
                        | ActorAiState::Attack
                )
            {
                apply_actor_gaze_toward(rt, actor, player_eye_pos, dt, 3.8);
            }
            rt.slew_head_gaze(dt);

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

    fn is_furniture_ref(&self, ref_id: u32, scene: &Scene) -> bool {
        if let Some(&mi) = self.marker_by_id.get(&ref_id) {
            if scene.markers[mi].is_furniture {
                return true;
            }
        }
        scene.furniture.iter().any(|f| f.form_id == ref_id)
    }

    pub(crate) fn override_package(&self, index: usize) -> Option<u32> {
        self.actors.get(index)?.override_pack_id
    }

    pub(crate) fn is_override(&self, index: usize, id: u32, pack: u32, rpg: &RpgState) -> bool {
        self.override_package(index).or_else(|| script_package(rpg, id)) == Some(pack)
    }

    pub(crate) fn select_active_package<'a>(
        &self,
        index: usize,
        hour: f32,
        actor: &ActorInstance,
        scene: &Scene,
        esm: &'a EsmIndex,
        rpg: &RpgState,
    ) -> Option<&'a PackageRecord> {
        scheduled_package(
            esm,
            rpg,
            hour,
            actor.form_id,
            actor.base_id,
            actor.race_id,
            actor.is_creature,
            scene.cell_form_id,
            self.override_package(index),
        )
    }

    /// A travel marker beyond the streaming window is still reachable on foot.
    /// Never mix coordinates from another world or an interior with this scene.
    fn persistent_travel_goal(pack: &PackageRecord, scene: &Scene, esm: &EsmIndex) -> Option<Vec3> {
        if scene.is_interior
            || !matches!(
                pack.package_type,
                PACK_TYPE_TRAVEL | PACK_TYPE_ESCORT | PACK_TYPE_DIALOGUE | PACK_TYPE_USE_WEAPON
            )
        {
            return None;
        }
        let loc = pack.location.filter(|loc| loc.loc_type == 0 && loc.loc_id != 0)?;
        let pos = *esm.persistent_positions.get(&loc.loc_id)?;
        let owner = PortalNode::from_owner(esm, *esm.door_owners.get(&loc.loc_id)?)?;
        if !matches!(owner, PortalNode::Worldspace(_)) || Some(owner) != PortalNode::from_scene(scene, esm) {
            return None;
        }
        pos.iter().all(|x| x.is_finite()).then(|| Vec3::from_array(pos))
    }

    /// Resolve a `PACK_TYPE_PATROL` starting marker in `scene` for `actor` at `actor_pos`.
    /// When a patrol chain starts in another cell and continues into `scene` via `XLKR`
    /// (for example, `VHDColonelMooreGotoPodiumPackage` after `VHDMooreTeleportTrigger` moves
    /// Moore onto the observation deck), return the first reachable in-scene marker on that chain.
    fn resolve_in_scene_patrol_seed(
        &self,
        pack: &PackageRecord,
        actor: &ActorInstance,
        actor_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
    ) -> Option<usize> {
        let seed_id = match pack.location {
            Some(loc) if loc.loc_type == 0 && loc.loc_id != 0 => loc.loc_id,
            Some(loc) if loc.loc_type == 6 => *esm.patrol.actor_links.get(&actor.form_id)?,
            _ => return None,
        };
        if let Some(&idx) = self.marker_by_id.get(&seed_id) {
            return Some(idx);
        }
        let mut cur = seed_id;
        let mut seen = HashSet::new();
        while cur != 0 && seen.insert(cur) {
            if let Some(&idx) = self.marker_by_id.get(&cur) {
                let m = &scene.markers[idx];
                let reachable = if !self.navmesh.is_empty() {
                    let path = self.navmesh.find_path(actor_pos, m.pos);
                    path.last()
                        .is_some_and(|&end| end.sub(m.pos).length() <= 160.0)
                } else {
                    (actor_pos.z - m.pos.z).abs() < 220.0
                };
                if reachable {
                    return Some(idx);
                }
            }
            let Some(&next) = esm.patrol.marker_links.get(&cur) else {
                break;
            };
            cur = next;
        }
        None
    }

    /// If `pack` targets a location in a DIFFERENT cell that is reachable through `self.portal_graph`,
    /// return the first `PortalHop` door to walk toward in `scene`!
    fn resolve_cross_cell_first_hop(
        &self,
        pack: &PackageRecord,
        actor: &ActorInstance,
        scene: &Scene,
        actor_pos: Vec3,
        actor_positions: &[(u32, u32, Vec3, bool)],
        esm: &EsmIndex,
        rpg: &RpgState,
    ) -> Option<PortalHop> {
        if !matches!(
            pack.package_type,
            PACK_TYPE_TRAVEL
                | PACK_TYPE_EAT
                | PACK_TYPE_SLEEP
                | PACK_TYPE_SANDBOX
                | PACK_TYPE_FLEE_NOT_COMBAT
                | PACK_TYPE_DIALOGUE
                | PACK_TYPE_ESCORT
                | PACK_TYPE_FOLLOW
                | PACK_TYPE_ACCOMPANY
                | PACK_TYPE_GUARD
                | PACK_TYPE_PATROL
        ) {
            return None;
        }
        if pack.package_type == PACK_TYPE_PATROL
            && self
                .resolve_in_scene_patrol_seed(pack, actor, actor_pos, scene, esm)
                .is_some()
        {
            return None;
        }
        let graph = self.portal_graph.as_ref()?;
        let cur_node = PortalNode::from_scene(scene, esm)?;
        let (node, pos) = if matches!(pack.package_type, PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY) {
            // Follow the leader's current placement rather than the original ACHR home.
            let target = pack.target.filter(|t| t.target_type == 0 && t.target_id != PLAYER_REF_ID)?;
            let pl = rpg.world_actors.get(target.target_id)?;
            if pl.is_dead || !rpg.is_ref_enabled(esm, target.target_id) {
                return None;
            }
            (PortalNode::from_cell_id(esm, pl.cell_id)?, Some(Vec3::from_array(pl.pos)))
        } else if let Some(loc) = pack.location.filter(|l| l.loc_type == 0 && l.loc_id != 0) {
            // When `PLDT` names a living actor (e.g. `VHDKimballMPGotoKimballPackage` targeting
            // `VHDKimballREF`), resolve their live position instead of their stale ESM editor spawn.
            if let Some(&(_, _, live_pos, alive)) = actor_positions
                .iter()
                .find(|&&(fid, bid, _, _)| fid == loc.loc_id || bid == loc.loc_id)
            {
                if !alive {
                    return None;
                }
                (cur_node, Some(live_pos))
            } else if let Some(pl) = rpg.world_actors.get(loc.loc_id) {
                if pl.is_dead || !rpg.is_ref_enabled(esm, loc.loc_id) {
                    return None;
                }
                (PortalNode::from_cell_id(esm, pl.cell_id)?, Some(Vec3::from_array(pl.pos)))
            } else {
                let dest = graph.resolve_package_destination(pack, esm)?;
                (dest.node, dest.pos)
            }
        } else {
            let dest = graph.resolve_package_destination(pack, esm)?;
            (dest.node, dest.pos)
        };
        if node == cur_node {
            // Same-world/same-cell vertical `XTEL` portals (such as ladders or lifts
            // connecting disconnected navmesh islands, e.g. Hoover Dam deck <-> helipad roof).
            let goal_pos = pos?;
            if self.navmesh.is_empty() {
                return None;
            }
            let direct = self.navmesh.find_path(actor_pos, goal_pos);
            if direct
                .last()
                .is_some_and(|&end| end.sub(goal_pos).length() <= 200.0)
            {
                return None;
            }
            let mut best: Option<(f32, PortalHop)> = None;
            for d in &scene.doors {
                if d.dest_door_ref_id == 0 || !rpg.is_ref_enabled(esm, d.form_id) {
                    continue;
                }
                let Some(&owner) = esm.door_owners.get(&d.dest_door_ref_id) else {
                    continue;
                };
                if PortalNode::from_owner(esm, owner) != Some(cur_node) {
                    continue;
                }
                let dest_cell_id = match cur_node {
                    PortalNode::InteriorCell(cid) => cid,
                    PortalNode::Worldspace(wid) => scene.cell_form_id.unwrap_or(wid),
                };
                let dest_world_edid = match &d.dest_target {
                    Some(crate::scene::DoorCellTarget::Exterior { world_edid, .. }) => {
                        world_edid.clone()
                    }
                    _ => String::new(),
                };
                let hop = PortalHop {
                    door_ref_id: d.form_id,
                    door_pos: d.pos,
                    from_node: cur_node,
                    to_node: cur_node,
                    dest_door_ref_id: d.dest_door_ref_id,
                    dest_cell_id,
                    dest_cell_name: d.dest_cell_name.clone(),
                    dest_world_edid,
                    dest_pos: d.dest_pos,
                    dest_yaw_rad: d.dest_rot[2],
                };
                if !self.navmesh.is_path_link_enabled(hop.door_ref_id)
                    || !hop.available_for_actor(actor.form_id, actor.base_id, scene, esm, rpg)
                {
                    continue;
                }
                let approach = Self::door_approach_pos(d, scene);
                let to_door = self.navmesh.find_path(actor_pos, approach);
                let door_ok = to_door
                    .last()
                    .is_some_and(|&end| end.sub(approach).length() <= 220.0);
                if !door_ok {
                    continue;
                }
                let from_exit = self.navmesh.find_path(d.dest_pos, goal_pos);
                let exit_ok = from_exit
                    .last()
                    .is_some_and(|&end| end.sub(goal_pos).length() <= 200.0);
                if !exit_ok {
                    continue;
                }
                let cost = actor_pos.sub(approach).length() + d.dest_pos.sub(goal_pos).length();
                if best.as_ref().is_none_or(|(b, _)| cost < *b) {
                    best = Some((cost, hop));
                }
            }
            return best.map(|(_, hop)| hop);
        }
        let hops = graph.find_portal_path_nodes(cur_node, node, Some(actor_pos), pos)?;
        hops.into_iter().next()
    }

    /// Authored navmesh standing spot in front of an `XTEL` door. When the reciprocal door
    /// is also in `scene.doors` (e.g. a same-world vertical ladder), its `XTEL` destination
    /// is the exact Gamebryo teleport marker on the walkway navmesh rather than the mesh origin.
    fn door_approach_pos(d: &crate::scene::DoorInstance, scene: &Scene) -> Vec3 {
        if d.dest_door_ref_id != 0 {
            if let Some(recip) = scene
                .doors
                .iter()
                .find(|r| r.form_id == d.dest_door_ref_id && r.dest_door_ref_id == d.form_id)
            {
                return recip.dest_pos;
            }
        }
        d.pos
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
        if let Some(f) = scene.furniture.iter().find(|f| f.form_id == id) {
            return Some(f.pos);
        }
        if let Some(a) = scene.activators.iter().find(|a| a.form_id == id) {
            return Some(a.pos);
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
        arrival_radius: f32,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        collider: &SpatialCollider,
    ) -> bool {
        let dist_to_goal = horiz_dist(rt.pos, goal);
        let z_ok = arrival_radius <= 92.0 || (rt.pos.z - goal.z).abs() <= 160.0;
        if dist_to_goal <= arrival_radius && z_ok {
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

    /// Respect the exact marker even if it was moved or disabled after the
    /// speaker entered the queue. A player-targeted package cannot follow a
    /// stale reference into a different cell.
    pub(crate) fn at_dialogue_location(
        &self, pack: &PackageRecord, speaker: Vec3, scene: &Scene, esm: &EsmIndex,
        rpg: &RpgState, actors: &[ActorRuntime],
    ) -> bool {
        let Some(loc) = pack.location else { return true };
        match loc.loc_type {
            0 if rpg.is_ref_enabled(esm, loc.loc_id) => {
                let goal = self.resolve_ref_position(Some(loc.loc_id), &[], scene)
                    .or_else(|| actors.iter().find(|a| a.form_id == loc.loc_id && a.is_alive_active()).map(|a| a.pos))
                    .or_else(|| Self::persistent_travel_goal(pack, scene, esm));
                goal.is_some_and(|p| speaker.sub(p).length() <= (loc.radius as f32).max(36.0))
            }
            1 => scene.cell_form_id == Some(loc.loc_id),
            2 | 3 => true,
            _ => false,
        }
    }

    /// An interactive package can wait behind another prompt. Only its original
    /// actor, still in the same package, may accept or retry it.
    pub(crate) fn accept_package_dialogue(
        &mut self, index: usize, actor: u32, pack_id: u32, rpg: &mut RpgState,
    ) -> bool {
        let Some(st) = self.actors.get_mut(index) else { return false };
        if st.active_pack_id != Some(pack_id) || st.pack_done_emitted { return false; }
        st.forcegreet_done = true;
        st.pack_done_emitted = true;

        // AddScriptPackage owns one invocation. A streaming rebuild forgets the
        // two flags above but can restore the override from either saved copy.
        // Release each matching copy before INFO and Done scripts run, so a new
        // grant survives. Let the next selection emit the usual End/Start events.
        if st.override_pack_id == Some(pack_id) {
            st.override_pack_id = None;
        }
        if script_package(rpg, actor) == Some(pack_id) {
            rpg.script_locals.remove(&(actor, SCRIPT_PACKAGE_SLOT));
        }
        if let Some(placed) = rpg.world_actors.placements.get_mut(&actor) {
            if placed.active_pack_id == Some(pack_id) { placed.active_pack_id = None; }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn step_package_dialogue(
        &mut self, i: usize, dt: f32, pack: &PackageRecord, data: openbryo_formats::esm::PackageDialogue,
        actor: &ActorInstance, rt: &mut ActorRuntime, positions: &[(u32, u32, Vec3, bool)],
        player: Vec3, scene: &Scene, esm: &EsmIndex, rpg: &RpgState, events: &mut RadiantTickEvents,
    ) {
        rt.state = ActorAiState::Idle;
        if self.actors[i].pack_done_emitted || !rpg.is_ref_enabled(esm, actor.form_id)
            || pack.location.is_some_and(|loc| !matches!(loc.loc_type, 0..=3)) { return; }
        let Some(target) = pack.target.filter(|t| t.target_type == 0 && t.target_id != 0
            && t.target_id != actor.form_id && t.count_or_dist >= 0) else { return };
        let listener = if target.target_id == PLAYER_REF_ID {
            player
        } else {
            if !rpg.is_ref_enabled(esm, target.target_id) { return; }
            let Some(point) = positions.iter().find(|a| a.0 == target.target_id && a.3).map(|a| a.2)
                .or_else(|| scene.activators.iter().find(|a| a.form_id == target.target_id
                    && esm.talking_activators.contains_key(&a.base_id)).map(|a| a.pos)) else { return };
            point
        };
        // A concrete PLDT is the speaker's position. PTDT independently
        // constrains the listener. Never replace a missing marker with home.
        let marker = pack.location.filter(|loc| loc.loc_type == 0);
        if let Some(loc) = marker {
            if !rpg.is_ref_enabled(esm, loc.loc_id) { return; }
            let Some(goal) = self.resolve_ref_position(Some(loc.loc_id), positions, scene)
                .or_else(|| Self::persistent_travel_goal(pack, scene, esm)) else { return };
            let tolerance = (loc.radius as f32).max(36.0);
            if rt.pos.sub(goal).length() > tolerance {
                self.step_travel_or_escort(i, dt, goal, false, player, 115.0, tolerance, actor, rt, &scene.collider);
                return;
            }
        } else if pack.location.is_some_and(|l| l.loc_type == 1 && scene.cell_form_id != Some(l.loc_id)) {
            return;
        }
        // The speaker can reach PLDT before the listener reaches PLD2.
        if !data.say_to && player_dialogue_area(pack, scene, esm, rpg, player) == Some(false) {
            return;
        }
        let delta = listener.sub(rt.pos);
        if !delta.length().is_finite() { return; }
        let range = dialogue_range_for_package(
            pack,
            target.count_or_dist,
            rt.pos,
            listener,
            scene,
            esm,
            rpg,
        );
        if delta.length() > range {
            if marker.is_none() {
                self.step_travel_or_escort(i, dt, listener, false, player, 125.0, 36.0, actor, rt, &scene.collider);
            }
            return;
        }
        self.actors[i].clear_path();
        let yaw = actor_facing_yaw_rad(delta.x, delta.y, actor.is_creature);
        rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, yaw, dt * 6.0);
        rt.update_aabb_public(actor);
        // Face the listener within the authored field of view before proposing a line.
        if data.fov > 0.0 && wrap_angle_rad(yaw - rt.yaw_rad).abs() > 0.5 * data.fov.to_radians() { return; }
        events.dialogue_packages.push(ForceGreetEvent {
            actor_idx: i, actor_form_id: actor.form_id, pack_id: pack.form_id,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn step_patrol(
        &mut self,
        i: usize,
        dt: f32,
        pack: &PackageRecord,
        actor: &ActorInstance,
        rt: &mut ActorRuntime,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        events: &mut RadiantTickEvents,
    ) {
        rt.state = ActorAiState::Idle;
        if self.actors[i].pack_done_emitted {
            return;
        }
        let held = rpg.script_locals.get(&(actor.form_id, crate::script::RESTRAINED_SLOT))
            .is_some_and(|&v| v != 0.0);
        if self.actors[i].patrol_chain.is_empty() {
            let seed = match pack.location {
                Some(loc) if matches!(loc.loc_type, 0 | 6) => {
                    self.resolve_in_scene_patrol_seed(pack, actor, rt.pos, scene, esm)
                }
                Some(loc) if matches!(loc.loc_type, 2 | 3) => {
                    let pos = if loc.loc_type == 2 { self.actors[i].package_origin } else { rt.home_pos };
                    self.patrol_indices.iter().copied().filter(|&idx| {
                        let m = &scene.markers[idx];
                        m.is_patrol_point && (loc.radius <= 0 || horiz_dist(m.pos, pos) <= loc.radius as f32)
                    }).min_by(|&a, &b| {
                        horiz_dist(scene.markers[a].pos, pos).total_cmp(&horiz_dist(scene.markers[b].pos, pos))
                    })
                }
                _ => None,
            };
            let Some(mut idx) = seed else {
                // Retain ordinary sandbox motion for a location-only package
                // without nearby points. Never substitute for a missing link.
                if !held && pack.location.is_some_and(|loc| matches!(loc.loc_type, 2 | 3)) {
                    self.step_sandbox(i, dt, rt.home_pos, 480.0, &HashSet::new(), actor, rt, scene);
                }
                return;
            };
            // Only follow XLKR. Proximity cannot establish the next stop and
            // might run another actor's result script in the current actor.
            let mut seen = HashSet::new();
            while seen.insert(idx) {
                self.actors[i].patrol_chain.push(idx);
                let Some(next) = scene.markers[idx].linked_ref_id.and_then(|id| self.marker_by_id.get(&id))
                    else { break };
                idx = *next;
            }
        }

        let st = &mut self.actors[i];
        if let Some(remaining) = &mut st.patrol_dwell {
            *remaining = (*remaining - dt).max(0.0);
            // A SayToDone block may release the restraint or queue another
            // response. Let the director handle it before advancing the route.
            if *remaining > 1e-6 || held || rpg.world_snapshot.condition_frame()
                .and_then(|f| f.speech).is_some_and(|s| s.speaker == actor.form_id) {
                return;
            }
            let marker = &scene.markers[st.patrol_chain[st.patrol_cursor]];
            if st.patrol_cursor + 1 < st.patrol_chain.len() {
                st.patrol_cursor += 1;
            } else {
                let next = match marker.linked_ref_id {
                    Some(id) => {
                        // An unloaded link is neither a loop nor a completed route.
                        let Some(next) = st.patrol_chain.iter().position(|&idx| scene.markers[idx].form_id == id)
                            else { return };
                        next
                    }
                    None => 0,
                };
                if esm.patrol.repeatable.get(&pack.form_id) == Some(&false) {
                    st.finish_route(actor, Some(pack), events);
                    return;
                }
                // A zero-duration single point is still just one arrival while
                // the actor stands on it, even on a repeatable package.
                if next == st.patrol_cursor && marker.patrol_idle_secs.unwrap_or_default() == 0.0
                    && rt.pos.sub(marker.pos).length() <= 48.0 {
                    return;
                }
                st.patrol_cursor = next;
            }
            st.patrol_dwell = None;
        }
        let marker = &scene.markers[st.patrol_chain[st.patrol_cursor]];
        if held || !rpg.is_ref_enabled(esm, marker.form_id) {
            return;
        }
        let goal = marker.pos;
        if rt.pos.sub(goal).length() <= 48.0 {
            st.clear_path();
            st.patrol_dwell = Some(marker.patrol_idle_secs.unwrap_or(0.0));
            // An editor/current-location search supplies a movement goal only.
            // Running a placed script requires a specific reference or actor link.
            if pack.location.is_some_and(|loc| matches!(loc.loc_type, 0 | 6))
                && esm.patrol.actions.contains_key(&marker.form_id) {
                events.patrol_arrivals.push(PatrolArrival {
                    actor_ref_id: actor.form_id, actor_base_id: actor.base_id, marker_ref_id: marker.form_id,
                });
            }
            return;
        }
        self.ensure_path_to(i, rt.pos, goal, dt);
        let speed = if actor.is_creature { 118.0 } else { 104.0 };
        self.advance_along_path(i, dt, speed, actor, rt, &scene.collider);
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

        let sit_radius = if furn_idx.is_some() { 84.0 } else { 42.0 };
        if horiz_dist(rt.pos, goal) <= sit_radius {
            self.actors[actor_idx].clear_path();
            self.actors[actor_idx].is_seated = furn_idx.is_some();
            if let Some(fi) = furn_idx {
                let m = &scene.markers[fi];
                self.actors[actor_idx].seated_furniture_ref_id = Some(m.form_id);
                let (fpos, frot, fkind) = resolve_furniture_slot(scene, &self.marker_by_id, m.form_id, m.pos);
                rt.pos = fpos;
                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, frot.unwrap_or(m.rot_z), dt * 4.0);
                rt.state = if is_sleep || fkind.is_bed() {
                    ActorAiState::Sleep
                } else if fkind == FurnitureKind::Other {
                    ActorAiState::Work
                } else {
                    ActorAiState::Sit
                };
            } else {
                self.actors[actor_idx].seated_furniture_ref_id = None;
                rt.state = ActorAiState::Idle;
            }
            rt.update_aabb_public(actor);
            return;
        }

        self.actors[actor_idx].is_seated = false;
        self.actors[actor_idx].seated_furniture_ref_id = None;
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
                if !matches!(
                    rt.state,
                    ActorAiState::Sit | ActorAiState::Sleep | ActorAiState::Work
                ) {
                    rt.state = ActorAiState::Sit;
                }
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
                let m = &scene.markers[fi];
                self.actors[actor_idx].is_seated = true;
                self.actors[actor_idx].seated_furniture_ref_id = Some(m.form_id);
                let (fpos, frot, fkind) = resolve_furniture_slot(scene, &self.marker_by_id, m.form_id, m.pos);
                rt.pos = fpos;
                rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, frot.unwrap_or(m.rot_z), (dt * 6.0).max(0.18));
                rt.state = if fkind.is_bed() {
                    ActorAiState::Sleep
                } else if fkind == FurnitureKind::Other {
                    ActorAiState::Work
                } else {
                    ActorAiState::Sit
                };
                rt.update_aabb_public(actor);
            } else {
                self.actors[actor_idx].is_seated = false;
                self.actors[actor_idx].seated_furniture_ref_id = None;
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
            let bonus = if prefer_bed
                && (m.furniture_kind.is_bed() || low.contains("bed") || low.contains("mattress"))
            {
                -200.0
            } else if !prefer_bed
                && (m.furniture_kind.is_sittable()
                    || low.contains("chair")
                    || low.contains("stool")
                    || low.contains("couch"))
            {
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
        if !goal_changed && st.path_idx < st.path.len()
            && (st.repath_timer > 0.0 || st.path_idx < st.detour_len)
        {
            return;
        }

        st.goal_pos = Some(goal);
        st.repath_timer = 1.25;
        st.detour_len = 0;
        // The periodic refresh interval is shorter than the stall timeout. A
        // refresh of the same goal is not evidence that the actor has moved.
        if goal_changed {
            st.stuck_timer = 0.0;
            st.last_progress_pos = start;
        }

        // A failed A* query on an existing mesh means disconnected or blocked.
        st.path = if self.navmesh.is_empty() {
            vec![goal]
        } else {
            self.navmesh.find_path(start, goal)
        };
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
        while st.path_idx < st.path.len() {
            let tolerance = if st.path_idx < st.detour_len { 2.0 } else { 24.0 };
            if horiz_dist(rt.pos, st.path[st.path_idx]) > tolerance { break; }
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

        // A NAVM triangle can run through a closed door. Always resolve the
        // capsule against live collision before sampling the supporting surface.
        let (cap_r, cap_h) = actor_capsule_dims(&actor.local_aabb, rt.scale_override, actor.is_creature);
        let final_xy = collider.resolve_capsule_horizontal(candidate, cap_r, cap_h, 28.0);
        let floor = collider.ground_height_below(final_xy.x, final_xy.y, rt.pos.z + 28.0, 80.0)
            .map(|(z, _)| z);
        let nav_z = self.navmesh.find_nearest_triangle(final_xy).and_then(|(_, proj)| {
            (horiz_dist(final_xy, proj) <= cap_r && (proj.z - rt.pos.z).abs() <= 32.0)
                .then_some(proj.z)
        });
        let Some(gz) = floor.or(nav_z).or_else(|| {
            (collider.triangle_count() == 0 && collider.terrain().cells().is_empty()
                && self.navmesh.is_empty()).then_some(rt.pos.z)
        }) else {
            st.clear_path();
            rt.state = ActorAiState::Idle;
            return;
        };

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

        // The NAVM funnel models a point. If a capsule cannot round a corner,
        // seek a short walkable detour, keeping the original goal and speed.
        if horiz_dist(rt.pos, st.last_progress_pos) >= 12.0 {
            st.last_progress_pos = rt.pos;
            st.stuck_timer = 0.0;
        } else {
            st.stuck_timer += dt;
            if st.stuck_timer > 1.8 {
                if let Some((mut local, skip)) = detour::around(
                    rt.pos, &st.path[st.path_idx..], cap_r, cap_h, &self.navmesh, collider,
                ) {
                    st.detour_len = local.len();
                    local.extend_from_slice(&st.path[st.path_idx + skip..]);
                    st.path = local;
                    st.path_idx = 0;
                    st.stuck_timer = 0.0;
                    st.last_progress_pos = rt.pos;
                } else {
                    st.clear_path();
                    st.pause_timer = 2.0;
                    rt.state = ActorAiState::Idle;
                }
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
        // Only humanoids and creatures with a `VTCK` voice type emit `HELLO` voice barks.
        let is_talking_creature = actor.is_creature
            && esm
                .creatures
                .get(&actor.base_id)
                .and_then(|c| c.voice_type_id)
                .is_some();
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
    let mut cond_ctx = rpg.build_condition_context_for_actor(
        esm,
        actor.base_id,
        actor.race_id,
        actor.is_creature,
        cell_form_id,
    );
    cond_ctx.speaker_ref_id = actor.form_id;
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

            // Resolve the authored AND/OR chain first, including unavailable terms.
            if !info.conditions_pass(&cond_ctx, esm) {
                continue;
            }
            if !info.allows_speaker(actor.base_id) {
                continue;
            }
            let mut matched_id = info.speaker_id.is_some();
            let mut matched_voice = false;
            let mut matched_faction = false;

            let quest_conditions = esm.quests.get(&info.quest_id).into_iter().flat_map(|q| &q.conditions);
            for cond in info.conditions.iter().chain(quest_conditions) {
                if !matches!(cond.func_id, 72 | 427 | 71)
                    || openbryo_formats::esm::eval_condition_with_esm(cond, &cond_ctx, esm) != Some(true)
                {
                    continue;
                }
                match cond.func_id {
                    72 => matched_id = true,
                    427 => matched_voice = true,
                    71 => matched_faction = true,
                    _ => {}
                }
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
pub(crate) use tests::test_room_for_guards;

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{
        DialogueDatabase, DialogueInfo, DialogueTopic, NavMeshRecord, NavMeshTriangle, NpcRecord,
        PackageLocation, PackageSchedule,
    };
    use openbryo_formats::math::{Aabb, Transform};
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
            external_conns: Vec::new(), door_portals: Vec::new()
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
            has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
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
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(100.0, 100.0, 112.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        }
    }

    pub(crate) fn test_room_for_guards() -> Scene {
        make_test_scene("owned room", vec![
            make_test_actor(501, 500, "Owner", "Owner", Vec3::ZERO),
            make_test_actor(503, 502, "Visitor", "Visitor", Vec3::new(45.0, 0.0, 0.0)),
        ], vec![])
    }

    #[test]
    fn actor_templates_evict_stale_geometry_and_keep_live_placements() {
        use crate::portal::{ActorTemplateCache, ActorWorldPlacement};
        let mut cache = ActorTemplateCache::new();
        let placement = |id: u32| ActorWorldPlacement {
            actor_ref_id: id, base_id: id + 500, is_creature: false, edid: String::new(),
            cell_id: 1, cell_name: String::new(), world_edid: String::new(), pos: [0.0; 3],
            yaw_rad: 0.0, active_pack_id: None, is_following_player: false, is_dead: false, hp: 1.0,
        };
        let actor = |id: u32| make_test_actor(id, id + 500, "A", "A", Vec3::ZERO);
        cache.insert(actor(1));
        let one = cache.geometry_bytes();
        cache.insert(actor(1));
        assert_eq!(cache.geometry_bytes(), one);
        for i in 2..=200 {
            cache.insert(actor(i));
        }
        assert!(cache.get_for_placement(&placement(1)).is_none());
        assert!(cache.get_for_placement(&placement(200)).is_some());
        assert_eq!(cache.geometry_bytes(), 128 * one);
        let mut large = actor(201);
        large.skin_rig = Some(crate::actors::ActorSkinRig::new(
            String::new(), Default::default(), vec![crate::actors::SkinBatchRig {
                bones: vec![], bone_node_indices: vec![], src_positions: vec![], src_normals: vec![],
                bone_indices: vec![], bone_weights: vec![],
                body_part_mask: vec![0; crate::streaming::MAX_NIF_CACHE_BYTES],
            }],
        ));
        cache.insert(large);
        assert!(cache.get_for_placement(&placement(201)).is_none());
        assert!(cache.geometry_bytes() <= crate::streaming::MAX_NIF_CACHE_BYTES);
    }

    #[test]
    fn sharing_a_skeleton_does_not_share_stats_or_inventory() {
        use crate::actors::{creature_from_geometry, ActorSkinRig};
        use openbryo_formats::esm::CreaRecord;
        let mut esm = crate::portal::make_two_interior_esm();
        esm.creatures.insert(501, CreaRecord {
            form_id: 501, edid: "Target".into(), full_name: "Small creature".into(),
            skeleton_model: Some("actors/creature/skeleton.nif".into()), model_parts: vec!["body.nif".into()],
            voice_type_id: None, template_id: None, base_scale: 0.75, acbs_flags: 0, level: 1,
            health: 18, attack_damage: 4, aggression: 0, inventory: Vec::new(), factions: Vec::new(),
            packages: Vec::new(), script_id: None, combat_style_id: None, body_part_data_id: None,
            kffz: Vec::new(), cscr: None, starts_dead: false, stats: Default::default(),
        });
        let mut model = make_test_actor(30, 31, "Donor", "Donor", Vec3::ZERO);
        model.is_creature = true;
        model.initially_dead = true;
        model.has_ranged_weapon = true;
        model.equipped_weapon_id = Some(92);
        model.loot_items.push((92, 5));
        assert!(creature_from_geometry(&esm, 502, 501, model.clone()).is_none());
        model.skin_rig = Some(ActorSkinRig::new(
            "Actors/Creature/Skeleton.nif".into(), Default::default(), vec![],
        ));
        let instance = creature_from_geometry(&esm, 502, 501, model).unwrap();
        assert_eq!((instance.form_id, instance.base_id), (502, 501));
        assert_eq!((instance.max_hp, instance.attack_damage), (18.0, 4.0));
        assert_eq!((instance.transform.scale, instance.local_height), (0.75, 96.0));
        assert!(!instance.initially_dead && !instance.has_ranged_weapon);
        assert!(instance.equipped_weapon_id.is_none() && instance.loot_items.is_empty());
    }

    #[test]
    fn exterior_walkers_keep_their_pose_across_loaded_tiles() {
        use crate::portal::{reconcile_scene_actors, ActorTemplateCache, ActorWorldPlacement};
        use crate::streaming::WorldStreamer;
        use crate::terrain::TerrainHeightMap;
        use openbryo_formats::esm::{DoorOwner, PersistentActorMeta, WorldMeta};
        let mut esm = crate::portal::make_two_interior_esm();
        let world = esm.worlds[0].form_id;
        let cell = esm.worlds[0].cells[0].form_id;
        esm.worlds.push(WorldMeta { form_id: 77, edid: "Other".into(), ..Default::default() });
        let start = Vec3::new(-72000.0, 6100.0, 0.0);
        let end = Vec3::new(-72000.0, 30.0, 0.0);
        let mut scene = make_test_scene("first", vec![make_test_actor(81, 82, "Traveler", "Traveler", start)], vec![]);
        scene.cell_form_id = Some(world);
        scene.is_interior = false;
        let mut rpg = RpgState::default();
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        live[0].state = ActorAiState::Walk;
        live[0].hp = 31.0;
        live[0].pos = end;
        live[0].yaw_rad = 1.25;
        live[0].combat_target = Some(42);
        let reg = &mut rpg.world_actors;
        reg.capture_exterior_walkers(&scene, &live, &esm);
        assert!(reg.is_empty());
        esm.persistent_actors.insert(81, PersistentActorMeta {
            ref_id: 81, base_id: 82, is_creature: false, edid: "Traveler".into(),
            home_owner: DoorOwner::World { world_idx: 0 }, home_pos: start.to_array(), home_rot_z: 0.0,
        });
        reg.capture_exterior_walkers(&scene, &live, &esm);
        assert_eq!(reg.get(81).unwrap().cell_id, cell);
        let stale = ActorWorldPlacement { pos: start.to_array(), cell_id: world,
            active_pack_id: Some(74), ..reg.get(81).unwrap().clone() };
        reg.record(stale.clone());
        for case in 0..4 {
            let mut invalid = live[0].clone();
            match case {
                0 => invalid.state = ActorAiState::Inactive,
                1 => invalid.pos.x = f32::NAN,
                2 => invalid.state = ActorAiState::Dead,
                _ => invalid.form_id += 1,
            }
            reg.capture_exterior_walkers(&scene, &[invalid], &esm);
            assert_eq!(reg.get(81), Some(&stale));
        }
        for other in [77, esm.interior_cells[0].form_id] {
            let moved = ActorWorldPlacement { cell_id: other, ..stale.clone() };
            reg.record(moved.clone());
            reg.capture_exterior_walkers(&scene, &live, &esm);
            assert_eq!(reg.get(81), Some(&moved));
        }
        reg.record(stale);
        reg.capture_exterior_walkers(&scene, &live, &esm);
        let placed = reg.get(81).unwrap();
        assert_eq!(placed.pos, end.to_array());
        assert_eq!((placed.hp, placed.yaw_rad, placed.active_pack_id), (31.0, 1.25, Some(74)));
        let mut next = make_test_scene("next", vec![], vec![]);
        next.is_interior = false;
        next.cell_form_id = Some(cell);
        let mut terrain = TerrainHeightMap::default();
        terrain.insert(-18, 0, vec![0.0; 33 * 33]);
        next.collider.set_terrain(terrain);
        let mut cache = ActorTemplateCache::new();
        cache.absorb_scene(&scene);
        assert_eq!(reconcile_scene_actors(&mut next, &esm, &rpg, &mut cache, None, |_, _| None), (0, 1));
        assert_eq!(reconcile_scene_actors(&mut next, &esm, &rpg, &mut cache, None, |_, _| None), (0, 0));
        let kept = WorldStreamer::preserve_actor_runtimes(&live, &next, &rpg);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].pos, end);
        assert_eq!(kept[0].combat_target, Some(42));
    }

    #[test]
    fn save_during_travel_captures_partial_moves_without_changing_the_live_registry() {
        use crate::save::SaveData;
        use openbryo_formats::esm::{DoorOwner, PersistentActorMeta};
        let mut esm = crate::portal::make_two_interior_esm();
        for (owner, cell, x) in [
            (DoorOwner::Interior { cell_idx: 0 }, esm.interior_cells[0].form_id, 100.0),
            (DoorOwner::World { world_idx: 0 }, esm.worlds[0].cells[0].form_id, -72000.0),
        ] {
            let pos = Vec3::new(x, 20.0, 0.0);
            let actor = make_test_actor(221, 222, "Walker", "Walker", pos);
            esm.persistent_actors.insert(221, PersistentActorMeta {
                ref_id: 221, base_id: 222, is_creature: false, edid: actor.edid.clone(),
                home_owner: owner, home_pos: pos.to_array(), home_rot_z: 0.0,
            });
            let mut scene = make_test_scene("local", vec![actor], vec![]);
            scene.cell_form_id = Some(cell);
            scene.is_interior = matches!(owner, DoorOwner::Interior { .. });
            let rpg = RpgState::default();
            let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
            live[0].pos.y += 37.5;
            live[0].yaw_rad = 0.75;
            live[0].hp = 68.0;
            let saved = SaveData::from_runtime("local", "", [0.0; 3], 0.0, 0.0, true, 9.0, &rpg)
                .with_live_actors(&scene, &live, &esm);
            assert!(rpg.world_actors.is_empty());
            let loaded = SaveData::from_json(&saved.to_json()).unwrap().into_rpg_state(&esm);
            let snapshot = loaded.world_actors.get(221).unwrap();
            assert_eq!(snapshot.pos, live[0].pos.to_array());
            assert_eq!((snapshot.yaw_rad, snapshot.hp, snapshot.cell_id), (0.75, 68.0, cell));
        }
    }

    #[test]
    fn script_moves_unloaded_actor_and_waits_for_enable_before_adding_live_slot() {
        use crate::director::ScriptDirector;
        use crate::portal::{materialize_script_arrivals, ActorTemplateCache};
        use crate::script::ScriptExecReport;
        use openbryo_formats::esm::{DoorOwner, PersistentActorMeta};
        let mut esm = crate::portal::make_two_interior_esm();
        let id = 802;
        let dest = 803;
        esm.initially_disabled_refs.insert(id);
        esm.persistent_actors.insert(id, PersistentActorMeta {
            ref_id: id, base_id: 804, is_creature: false, edid: "Visitor".into(),
            home_owner: DoorOwner::Interior { cell_idx: 1 }, home_pos: [40.0, 10.0, 0.0], home_rot_z: 1.25,
        });
        let pos = Vec3::new(312.0, 410.0, 0.0);
        esm.door_owners.insert(dest, DoorOwner::Interior { cell_idx: 0 });
        esm.persistent_positions.insert(dest, pos.to_array());
        let actor = make_test_actor(800, 801, "Host", "Host", Vec3::ZERO);
        let mut scene = make_test_scene("room", vec![actor], vec![]);
        scene.cell_form_id = Some(esm.interior_cells[0].form_id);
        let mut rpg = RpgState::default();
        let mut director = ScriptDirector::new();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        live[0].hp = 27.0;
        live[0].pos.x = 55.0;
        let mut templates = ActorTemplateCache::new();
        templates.insert(make_test_actor(id, 804, "Visitor", "Visitor", Vec3::ZERO));
        let mut report = ScriptExecReport::default();
        report.moved_refs.extend([(id, dest), (999, dest), (id, 888)]);
        director.ingest_external_report(report, &scene, &esm, &mut rpg, &mut ai, &mut live, Vec3::ZERO, 8.0);
        assert_eq!(rpg.world_actors.len(), 1);
        let placement = rpg.world_actors.get(id).unwrap();
        assert_eq!((placement.pos, placement.yaw_rad), (pos.to_array(), 1.25));
        assert!(director.take_pending_arrivals());
        assert!(!director.take_pending_arrivals());
        assert_eq!(materialize_script_arrivals(&mut scene, &esm, &rpg, &mut templates, None,
            |_, _| None, &mut live, &mut ai), 0);
        assert!(rpg.set_ref_enabled(&esm, id, true));
        let mut enabled = ScriptExecReport::default();
        enabled.enabled_refs.push(id);
        director.ingest_external_report(enabled, &scene, &esm, &mut rpg, &mut ai, &mut live, Vec3::ZERO, 8.0);
        assert!(director.take_pending_arrivals());
        for count in [1, 0] {
            assert_eq!(materialize_script_arrivals(&mut scene, &esm, &rpg, &mut templates, None,
                |_, _| None, &mut live, &mut ai), count);
        }
        assert_eq!(live.len(), 2);
        assert_eq!((live[0].hp, live[0].pos.x), (27.0, 55.0));
        assert_eq!((live[1].form_id, live[1].pos), (id, pos));
        assert!(ai.actor_snapshot(1).is_some());
        let mut leave = ScriptExecReport::default();
        leave.positioned_refs.push((id, [1.0, 2.0, 3.0], 90.0, Some(esm.interior_cells[1].form_id), false));
        director.ingest_external_report(leave, &scene, &esm, &mut rpg, &mut ai, &mut live, Vec3::ZERO, 8.0);
        assert_eq!(live[1].state, ActorAiState::Inactive);
        assert_eq!(rpg.world_actors.get(id).unwrap().hp, 100.0);
        assert!(!director.take_pending_arrivals());
    }

    #[test]
    fn enabled_persistent_actor_materializes_only_in_its_home_tile() {
        use crate::portal::{reconcile_scene_actors, ActorTemplateCache};
        use crate::terrain::TerrainHeightMap;
        use openbryo_formats::esm::{DoorOwner, PersistentActorMeta};
        let mut esm = crate::portal::make_two_interior_esm();
        let mut rpg = RpgState::default();
        let mut scene = make_test_scene("outside", vec![], vec![]);
        scene.is_interior = false;
        scene.cell_form_id = Some(esm.worlds[0].cells[0].form_id);
        let mut terrain = TerrainHeightMap::default();
        terrain.insert(-18, 0, vec![0.0; 33 * 33]);
        scene.collider.set_terrain(terrain);
        let mut templates = ActorTemplateCache::new();
        esm.initially_disabled_refs.insert(83);
        esm.enable_parents.insert(54, (83, false));
        for (id, y) in [(51, 10.0), (52, 20.0), (53, 6100.0), (54, 30.0)] {
            esm.initially_disabled_refs.insert(id);
            esm.persistent_actors.insert(id, PersistentActorMeta {
                ref_id: id, base_id: 80, is_creature: false, edid: String::new(),
                home_owner: DoorOwner::World { world_idx: 0 },
                home_pos: [-72000.0, y, 0.0], home_rot_z: 0.0,
            });
        }
        let build = |id, base| Some(make_test_actor(id, base, "Wanderer", "Wanderer", Vec3::ZERO));
        assert_eq!(reconcile_scene_actors(&mut scene, &esm, &rpg, &mut templates, None, build), (0, 0));
        rpg.enabled_refs.extend([53, 52, 51, 83]);
        assert_eq!(reconcile_scene_actors(&mut scene, &esm, &rpg, &mut templates, None, build), (0, 3));
        assert_eq!(scene.actors.iter().map(|a| a.form_id).collect::<Vec<_>>(), vec![51, 52, 54]);
        assert_eq!(scene.actors[0].transform.translation.y, 10.0);
        assert_eq!(scene.actors[1].transform.translation.y, 20.0);
        assert_eq!(reconcile_scene_actors(&mut scene, &esm, &rpg, &mut templates, None, build), (0, 0));
    }

    #[test]
    fn walkers_detour_around_live_obstacles_without_passing_through_closed_walls() {
        let start = Vec3::new(180.0, 400.0, 0.0);
        let goal = Vec3::new(660.0, 400.0, 0.0);
        for (bottom, top, sealed) in [(300.0, 500.0, false), (-100.0, 900.0, true)] {
            let actor = make_test_actor(51, 52, "Walker", "Walker", start);
            let mut scene = make_test_scene("room", vec![actor], vec![]);
            let wall = |y, z| Vec3::new(380.0, y, z);
            scene.collider.add_triangle(wall(bottom, 0.0), wall(top, 0.0), wall(top, 200.0));
            scene.collider.add_triangle(wall(bottom, 0.0), wall(top, 200.0), wall(bottom, 200.0));
            let mut ai = RadiantAiState::new_with_portal_graph(&scene, None);
            let mut live = ActorRuntime::from_scene_actors(&scene.actors, &RpgState::default());
            let mut detoured = false;
            let mut arrived = false;
            for _ in 0..450 {
                let prev = live[0].pos;
                arrived = ai.step_travel_or_escort(
                    0, 1.0/30.0, goal, false, start, 120.0, 36.0,
                    &scene.actors[0], &mut live[0], &scene.collider,
                );
                let p = live[0].pos;
                assert!(horiz_dist(prev, p) <= 4.01, "teleported {prev:?} -> {p:?}");
                assert!((p.x - 380.0).abs() >= 21.9 || p.y < bottom || p.y > top);
                detoured |= ai.actors[0].detour_len > 0;
                if arrived {break;}
            }
            if sealed {
                assert!(!arrived && live[0].pos.x < 380.0);
            } else {
                assert!(detoured && arrived, "did not get around the obstacle at {:?}", live[0].pos);
            }
        }
    }

    #[test]
    fn travel_near_current_location_stays_at_the_package_start_position() {
        let mut esm = crate::portal::make_two_interior_esm();
        let mut scene = make_test_scene("room", vec![], vec![]);
        let origin = Vec3::new(100.0, 100.0, 0.0);
        scene.actors.push(make_test_actor(51, 52, "Guard", "Guard", origin));
        let rpg = RpgState::default();
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let arrived = Vec3::new(600.0, 600.0, 0.0);
        live[0].pos = arrived;
        for (id, kind) in [(60, 2), (61, 3)] {
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: "Wait".into(), package_type: PACK_TYPE_TRAVEL,
                flags: 0, schedule: PackageSchedule::default(),
                location: Some(PackageLocation { loc_type: kind, loc_id: 0, radius: 0 }),
                target: None, conditions: vec![], on_begin_script: None,
                on_end_script: None, on_change_script: None,
            });
            ai.set_override_package(0, Some(id));
            for _ in 0..25 {
                ai.step(0.05, 10.0, origin, true, None, &scene, &esm, &rpg, &mut live);
            }
            if kind == 2 {
                assert_eq!(live[0].pos, arrived);
            } else {
                assert!(horiz_dist(live[0].pos, origin) < horiz_dist(arrived, origin));
            }
        }
    }

    #[test]
    fn distant_travel_uses_only_same_world_finite_marker_coordinates() {
        use openbryo_formats::esm::{DoorOwner, WorldMeta};
        let mut esm = crate::portal::make_two_interior_esm();
        esm.worlds.push(WorldMeta { form_id: 77, edid: "Other".into(), ..Default::default() });
        let mut scene = make_test_scene("outside", vec![], vec![]);
        scene.cell_form_id = Some(esm.worlds[0].form_id);
        scene.is_interior = false;
        let pack = PackageRecord {
            form_id: 78, edid: "Walk".to_string(), package_type: PACK_TYPE_TRAVEL,
            flags: 0, schedule: PackageSchedule::default(),
            location: Some(PackageLocation { loc_type: 0, loc_id: 79, radius: 0 }),
            target: None, conditions: vec![], on_begin_script: None,
            on_end_script: None, on_change_script: None,
        };
        let goal = |esm: &EsmIndex| RadiantAiState::persistent_travel_goal(&pack, &scene, esm);
        assert_eq!(goal(&esm), None);
        esm.persistent_positions.insert(79, [16000.0, -8100.0, 2.0]);
        for owner in [DoorOwner::World { world_idx: 1 }, DoorOwner::Interior { cell_idx: 0 }] {
            esm.door_owners.insert(79, owner);
            assert_eq!(goal(&esm), None);
        }
        esm.door_owners.insert(79, DoorOwner::World { world_idx: 0 });
        assert_eq!(goal(&esm), Some(Vec3::new(16000.0, -8100.0, 2.0)));
        esm.persistent_positions.insert(79, [f32::NAN, -8100.0, 2.0]);
        assert_eq!(goal(&esm), None);
    }

    #[test]
    fn patrol_respects_fractional_and_long_dwell_and_only_follows_authored_links() {
        use openbryo_formats::esm::PatrolAction;
        let mut esm = crate::portal::make_two_interior_esm();
        let origin = Vec3::new(300.0, 200.0, 0.0);
        let marker = |form_id, next, seconds| SceneMarker {
            form_id, edid: String::new(), pos: origin, rot_z: 0.0, is_furniture: false,
            furniture_kind: FurnitureKind::Other, linked_ref_id: next,
            patrol_idle_secs: Some(seconds), is_patrol_point: true,
        };
        let actor = make_test_actor(400, 401, "Guard", "Guard", origin);
        let scene = make_test_scene("room", vec![actor], vec![
            marker(82, Some(83), 0.0), // An unrelated point links into this patrol.
            marker(81, Some(83), 0.5), marker(83, None, 8.0),
        ]);
        for id in [81, 82, 83] {
            esm.patrol.actions.insert(id, PatrolAction { topic: Some(970), ..Default::default() });
        }
        let mut rpg = RpgState::default();
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        for (id, kind, seed, repeat) in [(65, 0, 81, false), (66, 6, 0, true), (67, 0, 99, false)] {
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: String::new(), package_type: PACK_TYPE_PATROL,
                flags: 0, schedule: PackageSchedule::default(),
                location: Some(PackageLocation { loc_type: kind, loc_id: seed, radius: 0 }),
                target: None, conditions: vec![], on_begin_script: None,
                on_end_script: Some(CompiledScript { bytecode: vec![0x19, 0, 0, 0], refs: vec![] }),
                on_change_script: None,
            });
            esm.patrol.repeatable.insert(id, repeat);
        }
        esm.patrol.actor_links.insert(400, 81);
        let tick = |ai: &mut RadiantAiState, live: &mut [ActorRuntime], rpg: &RpgState| {
            ai.step(0.05, 12.0, origin, true, None, &scene, &esm, rpg, live)
        };
        ai.set_override_package(0, Some(65));
        let mut stops = Vec::new();
        let mut done = Vec::new();
        for frame in 0..240 {
            if frame == 4 { ai.evaluate_package_now(0); }
            let events = tick(&mut ai, &mut live, &rpg);
            for arrived in events.patrol_arrivals { stops.push((frame, arrived.marker_ref_id)); }
            for event in events.package_lifecycle {
                if event.kind == PackageLifecycleKind::Done { done.push(frame); }
            }
            assert_eq!(events.package_scripts.len(), usize::from(frame == 170));
        }
        assert_eq!(stops, [(0, 81), (10, 83)]);
        assert_eq!(done, [170]);
        ai.set_override_package(0, Some(66));
        let mut stops = Vec::new();
        for frame in 0..185 {
            let events = tick(&mut ai, &mut live, &rpg);
            assert!(events.package_scripts.is_empty(), "no duplicate POEA on switching packages");
            for arrived in events.patrol_arrivals { stops.push((frame, arrived.marker_ref_id)); }
        }
        assert_eq!(stops, [(0, 81), (10, 83), (170, 81), (180, 83)]);
        ai.set_override_package(0, Some(67));
        assert!(tick(&mut ai, &mut live, &rpg).patrol_arrivals.is_empty());
        ai.set_override_package(0, Some(65));
        rpg.disabled_refs.insert(81);
        assert!(tick(&mut ai, &mut live, &rpg).patrol_arrivals.is_empty());
        rpg.disabled_refs.remove(&81);
        assert_eq!(tick(&mut ai, &mut live, &rpg).patrol_arrivals[0].marker_ref_id, 81);
    }

    #[test]
    fn patrol_rejects_guessed_arrivals_and_does_not_replay_zero_dwell_every_frame() {
        let mut esm = crate::portal::make_two_interior_esm();
        let pos = Vec3::new(300.0, 200.0, 0.0);
        let marker = SceneMarker {
            form_id: 81, edid: String::new(), pos, rot_z: 0.0, is_furniture: false,
            furniture_kind: FurnitureKind::Other, linked_ref_id: None,
            patrol_idle_secs: Some(0.0), is_patrol_point: true,
        };
        let scene = make_test_scene("room", vec![make_test_actor(51, 52, "A", "A", pos)], vec![marker]);
        esm.patrol.actions.insert(81, openbryo_formats::esm::PatrolAction { topic: Some(101), ..Default::default() });
        let rpg = RpgState::default();
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        for (id, kind) in [(60, 2), (61, 6), (62, 0)] {
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: String::new(), package_type: PACK_TYPE_PATROL, flags: 0,
                schedule: PackageSchedule::default(), location: Some(PackageLocation { loc_type: kind, loc_id: 81, radius: 0 }),
                target: None, conditions: vec![], on_begin_script: None, on_end_script: None, on_change_script: None,
            });
            esm.patrol.repeatable.insert(id, true);
            ai.set_override_package(0, Some(id));
            let arrivals: usize = (0..30).map(|_| {
                ai.step(0.05, 12.0, pos, true, None, &scene, &esm, &rpg, &mut live).patrol_arrivals.len()
            }).sum();
            assert_eq!(arrivals, usize::from(kind == 0));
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
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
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
                acbs_flags: 0,
                services: 0,
                level: 5,
                base_health: 100,
                aggression: 0,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: vec![0x0050_0001],
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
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
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["Howdy, pardner!".to_string()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: Vec::new(),
            linked_topics: Vec::new(),
            follow_up_infos: Vec::new(),
            add_topics: Vec::new(),
            speaker_id: Some(0x0040_0001),
            result_scripts: Vec::new(),
            end_scripts: Vec::new(),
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
    fn generic_pack_escort_furniture_travel_forcegreet_and_look_work() {
        let m_chair = SceneMarker {
            form_id: 0x0010_55B8,
            edid: "ExamChairREF".to_string(),
            pos: Vec3::new(620.0, 620.0, 0.0),
            rot_z: 1.5,
            is_furniture: true,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Chair,
            linked_ref_id: None,
            patrol_idle_secs: None,
            is_patrol_point: false,
        };
        let npc = make_test_actor(
            0x0010_4C0F,
            0x0010_4C0C,
            "TestGuide",
            "Guide",
            Vec3::new(100.0, 100.0, 0.0),
        );
        let scene = make_test_scene("TestInterior", vec![npc], vec![m_chair]);
        let mut packages = HashMap::new();
        packages.insert(
            0x0050_0010,
            PackageRecord {
                form_id: 0x0050_0010,
                edid: "GenericEscortToChair".to_string(),
                package_type: PACK_TYPE_ESCORT,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 0,
                    loc_id: 0x0010_55B8,
                    radius: 0,
                }),
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        );
        packages.insert(
            0x0050_0011,
            PackageRecord {
                form_id: 0x0050_0011,
                edid: "GenericSitChair".to_string(),
                package_type: PACK_TYPE_TRAVEL,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 0,
                    loc_id: 0x0010_55B8,
                    radius: 0,
                }),
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: Some(CompiledScript { bytecode: vec![0], refs: vec![] }),
                on_change_script: None,
            },
        );
        packages.insert(
            0x0050_0012,
            PackageRecord {
                form_id: 0x0050_0012,
                edid: "GenericForceGreet".to_string(),
                package_type: PACK_TYPE_DIALOGUE,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 0,
                    loc_id: 0x0010_55B8,
                    radius: 0,
                }),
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
        .with_packages(packages);

        let rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        radiant.set_override_package(0, Some(0x0050_0010));

        // 1. Generic PACK_TYPE_ESCORT pauses when player lags far behind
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
        assert!(waited, "PACK_TYPE_ESCORT should pause when player lags behind");

        // 2. Generic PACK_TYPE_TRAVEL to FURN seats the actor and records current_furniture_ref_id!
        radiant.set_override_package(0, Some(0x0050_0011));
        let mut endings = 0;
        for _ in 0..160 {
            let ppos = runtimes[0].pos;
            let ev = radiant.step(0.05, 10.0, ppos, true, None, &scene, &esm, &rpg, &mut runtimes);
            endings += ev.package_scripts.len();
            if !ev.package_scripts.is_empty() {
                assert_eq!(ev.package_scripts[0].actor_ref_id, scene.actors[0].form_id);
                assert!(ev.package_lifecycle.iter().any(|e| e.kind == PackageLifecycleKind::Done));
            }
        }
        assert_eq!(endings, 1, "POEA must run on arrival even if the same package stays selected");
        assert!(radiant.actor_snapshot(0).unwrap().is_seated);
        assert_eq!(runtimes[0].current_furniture_ref_id, Some(0x0010_55B8));
        assert_eq!(runtimes[0].state, ActorAiState::Sit);

        // 3. Generic PACK_TYPE_DIALOGUE emits ForceGreetEvent once player is in range!
        radiant.set_override_package(0, Some(0x0050_0012));
        let ppos = runtimes[0].pos.add(Vec3::new(100.0, 0.0, 0.0));
        let ev = radiant.step(0.05, 10.0, ppos, true, None, &scene, &esm, &rpg, &mut runtimes);
        assert!(ev.package_scripts.is_empty(), "no repeated POEA on the next package switch");
        assert_eq!(ev.force_greets.len(), 1);
        assert_eq!(ev.force_greets[0].actor_form_id, 0x0010_4C0F);

        // 4. Generic Look / StopLook tracks target
        radiant.set_look_target(0, Some(PLAYER_REF_ID));
        assert_eq!(radiant.look_target(0), Some(PLAYER_REF_ID));
        radiant.set_look_target(0, None);
        assert_eq!(radiant.look_target(0), None);
    }

    #[test]
    fn locationless_player_forcegreet_approaches_beyond_950u() {
        let mut packages = HashMap::new();
        packages.insert(
            0x0014_83FD,
            PackageRecord {
                form_id: 0x0014_83FD,
                edid: "vHDNCROliverDialoguePackage2".into(),
                package_type: PACK_TYPE_DIALOGUE,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: None,
                target: Some(openbryo_formats::esm::PackageTarget {
                    target_type: 0,
                    target_id: PLAYER_REF_ID,
                    count_or_dist: 256,
                }),
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        );
        let npc = make_test_actor(
            0x0014_83F1,
            0x0013_00A9,
            "vHDGeneralOliverRef2",
            "General Lee Oliver",
            Vec3::new(0.0, 0.0, 0.0),
        );
        let mut scene = make_test_scene("LegateCamp", vec![npc], Vec::new());
        scene.navmeshes.clear();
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
        )
        .with_packages(packages);
        let rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        radiant.set_override_package(0, Some(0x0014_83FD));

        // Player stands 1500u away (like Legate's Camp Oliver cutscene, > 950u).
        let player_pos = Vec3::new(1500.0, 0.0, 0.0);
        let mut greeted = false;
        for _ in 0..400 {
            let ev = radiant.step(
                0.05,
                12.0,
                player_pos,
                false,
                None,
                &scene,
                &esm,
                &rpg,
                &mut runtimes,
            );
            if !ev.force_greets.is_empty() {
                greeted = true;
                break;
            }
        }
        assert!(
            greeted,
            "locationless player ForceGreet must walk from 1500u and greet (final pos={:?})",
            runtimes[0].pos
        );
    }
}
