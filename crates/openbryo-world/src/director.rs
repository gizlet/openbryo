//! Live event-driven Bethesda Gamebryo `SCDA` Script Director, `XPRM` Trigger Volume
//! detector, multi-NPC `Say`/`SayTo`/`StartConversation` Scene Player, and authentic
//! Fallout: New Vegas `REPU` Faction Reputation matrix.

use std::collections::{HashMap, HashSet, VecDeque};

use openbryo_formats::esm::{CompiledScript, EsmIndex};
use openbryo_formats::math::Vec3;

use crate::radiant::{actor_facing_yaw_rad, slerp_yaw_rad, RadiantAiState};
use crate::rpg::{ActorAiState, ActorRuntime, RpgState};
use crate::scene::Scene;
use crate::script::{
    reputation_tier_for_score, ReputationDelta, SayKind, SayRequest, ScriptContext,
    ScriptExecReport, ScriptVm, BLOCK_GAME_MODE, BLOCK_ON_ACTIVATE, BLOCK_ON_DEATH, BLOCK_ON_HIT,
    BLOCK_ON_HIT_WITH, BLOCK_ON_LOAD, BLOCK_ON_TRIGGER, BLOCK_ON_TRIGGER_ENTER,
    BLOCK_ON_TRIGGER_LEAVE, BLOCK_SAY_TO_DONE, PLAYER_REF_ID,
};

/// Well-known Fallout: New Vegas Goodsprings `REPU` FormIDs.
pub const REPU_GOODSPRINGS_ID: u32 = 0x0010_4C22;
pub const REPU_POWDER_GANGERS_ID: u32 = 0x0015_58E6;

/// Well-known Prospector Saloon confrontation FormIDs.
pub const REF_JOE_COBB_SALOON: u32 = 0x0010_4C68;
pub const REF_TRUDY_SALOON: u32 = 0x0010_4C6D;
pub const REF_JOE_COBB_TRIGGER: u32 = 0x0010_521E;
pub const DIAL_JOE_COBB_INTRO: u32 = 0x0010_4DE7;
pub const DIAL_TRUDY_TO_JOE: u32 = 0x0010_5216;

/// Authentic Fallout: New Vegas 4×4 Faction Reputation Title Matrix `(fame_tier, infamy_tier)`.
/// Returns `(English title, Chinese title)`.
pub fn reputation_title(fame_tier: u8, infamy_tier: u8) -> (&'static str, &'static str) {
    match (fame_tier.min(3), infamy_tier.min(3)) {
        (0, 0) => ("Neutral", "中立"),
        (1, 0) => ("Accepted", "受接纳"),
        (2, 0) => ("Liked", "受喜爱"),
        (3, 0) => ("Idolized", "受崇拜"),
        (0, 1) => ("Shunned", "被排斥"),
        (1, 1) => ("Mixed", "毁誉参半"),
        (2, 1) => ("Smiling Troublemaker", "笑面捣蛋鬼"),
        (3, 1) => ("Good-Natured Rascal", "善良恶棍"),
        (0, 2) => ("Hated", "遭憎恨"),
        (1, 2) => ("Sneering Punk", "桀骜恶徒"),
        (2, 2) => ("Merciful Thug", "仁慈暴徒"),
        (3, 2) => ("Dark Hero", "暗黑英雄"),
        (0, 3) => ("Vilified", "遭唾弃"),
        (1, 3) => ("Soft-Hearted Devil", "心软恶魔"),
        (2, 3) => ("Soft-Hearted Devil", "心软恶魔"),
        (3, 3) => ("Wild Child", "狂野之子"),
        _ => ("Neutral", "中立"),
    }
}

/// Bilingual display name for a Fallout: New Vegas `REPU` faction record.
pub fn faction_display_name(edid: &str, full_name: &str, is_zh: bool) -> String {
    if !is_zh {
        return if !full_name.is_empty() {
            full_name.to_string()
        } else {
            edid.to_string()
        };
    }
    if crate::identity::has_non_ascii(full_name) {
        return full_name.to_string();
    }
    let low = format!("{edid} {full_name}").to_ascii_lowercase();
    if low.contains("goodsprings") {
        "古德斯普林斯".to_string()
    } else if low.contains("powder") {
        "炸药帮".to_string()
    } else if low.contains("ncr") {
        "新加州共和国".to_string()
    } else if low.contains("legion") || low.contains("caesar") {
        "凯撒军团".to_string()
    } else if low.contains("primm") {
        "普瑞姆".to_string()
    } else if low.contains("novac") {
        "诺瓦克".to_string()
    } else if low.contains("freeside") {
        "自由城".to_string()
    } else if low.contains("strip") {
        "赌城大道".to_string()
    } else if low.contains("boomer") {
        "大炮帮".to_string()
    } else if low.contains("brotherhood") {
        "钢铁兄弟会".to_string()
    } else if low.contains("followers") {
        "天启追随者".to_string()
    } else if low.contains("khan") {
        "大汗帮".to_string()
    } else if low.contains("white glove") || low.contains("whiteglove") {
        "白手套协会".to_string()
    } else if !full_name.is_empty() {
        full_name.to_string()
    } else {
        edid.to_string()
    }
}

/// Snapshot of a player's standing with one `REPU` faction (used by Pip-Boy STATS & UI).
#[derive(Clone, Debug, PartialEq)]
pub struct ReputationStanding {
    pub rep_id: u32,
    pub edid: String,
    pub faction_name_en: String,
    pub faction_name_zh: String,
    pub fame: f32,
    pub infamy: f32,
    pub fame_tier: u8,
    pub infamy_tier: u8,
    pub title_en: &'static str,
    pub title_zh: &'static str,
}

/// Collect all discovered/non-neutral (plus Goodsprings & Powder Gangers) faction standings.
pub fn collect_reputation_standings(esm: &EsmIndex, rpg: &RpgState) -> Vec<ReputationStanding> {
    let mut ids: Vec<u32> = rpg.reputations.keys().copied().collect();
    // Always surface Goodsprings & Powder Gangers if present in ESM or modified in RPG state.
    for default_id in [REPU_GOODSPRINGS_ID, REPU_POWDER_GANGERS_ID] {
        if !ids.contains(&default_id)
            && (esm.reputations.contains_key(&default_id) || rpg.reputations.contains_key(&default_id))
        {
            ids.push(default_id);
        }
    }
    ids.sort_unstable();
    // Prioritize Goodsprings first, then Powder Gangers, then others alphabetically.
    ids.sort_by_key(|&id| match id {
        REPU_GOODSPRINGS_ID => 0u8,
        REPU_POWDER_GANGERS_ID => 1u8,
        _ => 2u8,
    });

    ids.into_iter()
        .map(|rep_id| {
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            let (edid, full_name, pos_th, neg_th) = if let Some(rec) = esm.reputations.get(&rep_id)
            {
                (
                    rec.edid.clone(),
                    rec.full_name.clone(),
                    rec.positive_threshold,
                    rec.negative_threshold,
                )
            } else if rep_id == REPU_GOODSPRINGS_ID {
                (
                    "RepNVGoodsprings".to_string(),
                    "Goodsprings".to_string(),
                    15.0,
                    15.0,
                )
            } else if rep_id == REPU_POWDER_GANGERS_ID {
                (
                    "RepNVPowderGanger".to_string(),
                    "Powder Gangers".to_string(),
                    30.0,
                    30.0,
                )
            } else {
                (
                    format!("REPU_{rep_id:08x}"),
                    format!("Faction 0x{rep_id:08x}"),
                    30.0,
                    30.0,
                )
            };
            let fame_tier = reputation_tier_for_score(fame, pos_th);
            let infamy_tier = reputation_tier_for_score(infamy, neg_th);
            let (title_en, title_zh) = reputation_title(fame_tier, infamy_tier);
            ReputationStanding {
                rep_id,
                faction_name_en: faction_display_name(&edid, &full_name, false),
                faction_name_zh: faction_display_name(&edid, &full_name, true),
                edid,
                fame,
                infamy,
                fame_tier,
                infamy_tier,
                title_en,
                title_zh,
            }
        })
        .collect()
}

/// Top-left authentic Fallout: New Vegas Reputation Gained/Lost notification banner event.
#[derive(Clone, Debug, PartialEq)]
pub struct ReputationBannerEvent {
    pub rep_id: u32,
    pub faction_name_en: String,
    pub faction_name_zh: String,
    pub delta_label_en: &'static str,
    pub delta_label_zh: &'static str,
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub is_positive: bool,
    pub tier_changed: bool,
    pub fame_tier: u8,
    pub infamy_tier: u8,
}

/// Build a `ReputationBannerEvent` from a raw `ReputationDelta`.
pub fn build_reputation_banner(esm: &EsmIndex, delta: &ReputationDelta) -> ReputationBannerEvent {
    let (edid, full_name, pos_th, neg_th) = if let Some(rec) = esm.reputations.get(&delta.rep_id) {
        (
            rec.edid.as_str(),
            rec.full_name.as_str(),
            rec.positive_threshold,
            rec.negative_threshold,
        )
    } else if delta.rep_id == REPU_GOODSPRINGS_ID {
        ("RepNVGoodsprings", "Goodsprings", 15.0, 15.0)
    } else if delta.rep_id == REPU_POWDER_GANGERS_ID {
        ("RepNVPowderGanger", "Powder Gangers", 30.0, 30.0)
    } else {
        ("Faction", "Mojave Faction", 30.0, 30.0)
    };
    let old_ft = reputation_tier_for_score(delta.old_fame, pos_th);
    let old_it = reputation_tier_for_score(delta.old_infamy, neg_th);
    let fame_tier = reputation_tier_for_score(delta.new_fame, pos_th);
    let infamy_tier = reputation_tier_for_score(delta.new_infamy, neg_th);
    let (title_en, title_zh) = reputation_title(fame_tier, infamy_tier);
    let (delta_label_en, delta_label_zh) = match (delta.is_positive, delta.delta_points >= 0.0) {
        (true, true) => ("Fame Gained!", "声望提升！"),
        (true, false) => ("Fame Lost", "声望下降"),
        (false, true) => ("Infamy Gained!", "恶名增加！"),
        (false, false) => ("Infamy Reduced", "恶名降低"),
    };
    ReputationBannerEvent {
        rep_id: delta.rep_id,
        faction_name_en: faction_display_name(edid, full_name, false),
        faction_name_zh: faction_display_name(edid, full_name, true),
        delta_label_en,
        delta_label_zh,
        title_en,
        title_zh,
        is_positive: delta.is_positive,
        tier_changed: old_ft != fame_tier || old_it != infamy_tier,
        fame_tier,
        infamy_tier,
    }
}

/// Directly apply faction reputation points (e.g. from quest completion) and return the
/// resulting `ReputationBannerEvent`.
pub fn apply_faction_reputation(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    rep_id: u32,
    is_positive: bool,
    points: f32,
) -> ReputationBannerEvent {
    let scale = esm
        .reputations
        .get(&rep_id)
        .map(|r| {
            if is_positive {
                r.positive_threshold
            } else {
                r.negative_threshold
            }
        })
        .unwrap_or(if rep_id == REPU_GOODSPRINGS_ID {
            15.0
        } else {
            30.0
        })
        .max(5.0);
    let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
    let (old_fame, old_infamy) = *entry;
    if is_positive {
        entry.0 = (entry.0 + points).clamp(0.0, scale);
    } else {
        entry.1 = (entry.1 + points).clamp(0.0, scale);
    }
    let (new_fame, new_infamy) = *entry;
    let delta = ReputationDelta {
        rep_id,
        is_positive,
        delta_points: points,
        old_fame,
        old_infamy,
        new_fame,
        new_infamy,
    };
    build_reputation_banner(esm, &delta)
}

/// Active spoken line inside the multi-NPC `Say` / `SayTo` Scene Player.
#[derive(Clone, Debug)]
pub struct ActiveSceneLine {
    pub kind: SayKind,
    pub speaker_ref_id: u32,
    pub speaker_base_id: u32,
    pub speaker_name: String,
    pub target_ref_id: Option<u32>,
    pub topic_id: u32,
    pub info_form_id: u32,
    pub response_num: u8,
    pub quest_edid: String,
    pub voice_type: Option<String>,
    pub text: String,
    pub duration_secs: f32,
    pub elapsed_secs: f32,
    pub result_scripts: Vec<CompiledScript>,
    pub linked_topics: Vec<u32>,
    pub started: bool,
}

/// Emitted once when a `Say` / `SayTo` scene line begins speaking so `openbryo-app` plays the
/// real `.ogg` voice file and shows the crisp scene subtitle.
#[derive(Clone, Debug)]
pub struct SceneSpeechStartEvent {
    pub speaker_ref_id: u32,
    pub speaker_name: String,
    pub target_ref_id: Option<u32>,
    pub topic_id: u32,
    pub info_form_id: u32,
    pub response_num: u8,
    pub quest_edid: String,
    pub voice_type: Option<String>,
    pub text: String,
    pub duration_secs: f32,
}

/// Aggregated events emitted by one `ScriptDirector` tick or event dispatch.
#[derive(Clone, Debug, Default)]
pub struct DirectorTickOutput {
    pub speech_starts: Vec<SceneSpeechStartEvent>,
    pub reputation_banners: Vec<ReputationBannerEvent>,
    pub queued_messages: Vec<u32>,
    pub toasts: Vec<String>,
    pub sounds: Vec<String>,
    pub blocks_executed: usize,
    pub triggers_fired: usize,
    pub unknown_opcodes: Vec<u16>,
}

impl DirectorTickOutput {
    pub fn merge(&mut self, other: DirectorTickOutput) {
        self.speech_starts.extend(other.speech_starts);
        self.reputation_banners.extend(other.reputation_banners);
        self.queued_messages.extend(other.queued_messages);
        self.toasts.extend(other.toasts);
        self.sounds.extend(other.sounds);
        self.blocks_executed += other.blocks_executed;
        self.triggers_fired += other.triggers_fired;
        self.unknown_opcodes.extend(other.unknown_opcodes);
    }
}

/// Live event-driven `SCDA` Script Director managing active `QUST` `GameMode` scripts,
/// `XPRM` `TriggerVolume` enter/inside/leave transitions, `OnActivate`/`OnDeath`/`OnHit`
/// dispatch, `MESG`/`GetButtonPressed` queues, and multi-NPC `Say`/`SayTo` scenes.
#[derive(Clone, Debug, Default)]
pub struct ScriptDirector {
    tick_accum: f32,
    /// Per `TriggerVolume.form_id` -> set of actor FormIDs currently inside (`PLAYER_REF_ID` + scene actors).
    trigger_inside: HashMap<u32, HashSet<u32>>,
    /// Scripted refs whose `Begin OnLoad` already ran in the current cell.
    fired_onload: HashSet<u32>,
    /// Currently playing multi-NPC `Say`/`SayTo` line.
    pub current_scene_line: Option<ActiveSceneLine>,
    /// Queued follow-up `Say`/`SayTo` scene lines.
    pub scene_queue: VecDeque<ActiveSceneLine>,
    /// Queued `ShowMessage` `MESG` FormIDs waiting for UI modal/toast presentation.
    pub pending_mesg_queue: VecDeque<u32>,
    /// Button index clicked on the most recent `MESG` modal (consumed by `GetButtonPressed`).
    pub last_button_pressed: Option<i32>,
    /// Active `IMAD` image space modifier FormIDs with remaining fade durations.
    pub active_imods: HashMap<u32, f32>,
    /// Player controls disabled flag driven by `DisablePlayerControls`/`EnablePlayerControls`.
    pub controls_disabled: bool,
    /// Post-argument walkout steering for Joe Cobb inside Prospector Saloon.
    saloon_cobb_exit_walk: bool,
    /// Active quest FormIDs whose `QUST::SCRI` `Begin GameMode` runs at 4 Hz.
    active_quest_ids: Vec<u32>,
    // Diagnostic telemetry
    pub total_ticks: u64,
    pub total_blocks_executed: u64,
    pub total_triggers_fired: u64,
    pub total_scenes_played: u64,
    pub unknown_opcode_count: u64,
}

impl ScriptDirector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed the clicked button index from a `MESG` modal back to `GetButtonPressed`.
    pub fn notify_mesg_button(&mut self, button_idx: i32) {
        self.last_button_pressed = Some(button_idx);
    }

    /// Pop the next `ShowMessage` `MESG` FormID queued by an `SCDA` script.
    pub fn pop_pending_mesg(&mut self) -> Option<u32> {
        self.pending_mesg_queue.pop_front()
    }

    /// True if the given actor reference is currently speaking a `Say`/`SayTo` scene line.
    pub fn is_talking(&self, actor_ref_id: u32) -> bool {
        self.current_scene_line
            .as_ref()
            .map(|l| l.speaker_ref_id == actor_ref_id)
            .unwrap_or(false)
    }

    /// Return the currently speaking actor's `ACHR` FormID during an active `Say`/`SayTo` scene.
    pub fn active_speaker_ref_id(&self) -> Option<u32> {
        self.current_scene_line.as_ref().map(|l| l.speaker_ref_id)
    }

    /// Return `(speaker_name, spoken_text)` for the active multi-NPC `Say`/`SayTo` scene line.
    pub fn active_subtitle(&self) -> Option<(&str, &str)> {
        self.current_scene_line
            .as_ref()
            .map(|l| (l.speaker_name.as_str(), l.text.as_str()))
    }

    /// Reset per-cell trigger/load state when entering a new cell, register active Goodsprings
    /// quests, fire `Begin OnLoad` on scripted cell refs, and check entry triggers (such as
    /// `GSJoeCobbTriggerRef` in `GSProspectorSaloonInterior`!).
    #[allow(clippy::too_many_arguments)]
    pub fn on_enter_cell(
        &mut self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        self.trigger_inside.clear();
        self.fired_onload.clear();
        self.current_scene_line = None;
        self.scene_queue.clear();
        self.saloon_cobb_exit_walk = false;

        self.refresh_active_quests(esm, rpg);

        let mut out = DirectorTickOutput::default();

        // 1. Run `Begin OnLoad` once for scripted actors & activators in the loaded cell.
        let mut onload_targets: Vec<(u32, u32, u32, [f32; 3])> = Vec::new();
        for a in &scene.actors {
            if rpg.disabled_refs.contains(&a.form_id) || rpg.dead_actors.contains(&a.form_id) {
                continue;
            }
            if let Some(sid) = esm.resolve_object_script(a.base_id) {
                onload_targets.push((a.form_id, a.base_id, sid, a.transform.translation.to_array()));
            }
        }
        for act in &scene.activators {
            if rpg.disabled_refs.contains(&act.form_id) {
                continue;
            }
            if let Some(sid) = esm.resolve_object_script(act.base_id) {
                onload_targets.push((act.form_id, act.base_id, sid, act.pos.to_array()));
            }
        }
        for (ref_id, base_id, script_id, pos) in onload_targets {
            if !self.fired_onload.insert(ref_id) {
                continue;
            }
            if let Some(sc) = esm.scripts.get(&script_id) {
                let ctx = self.build_context(
                    ref_id,
                    ref_id,
                    base_id,
                    pos,
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    0.0,
                    Some(BLOCK_ON_LOAD),
                    None,
                    None,
                    PLAYER_REF_ID,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, &mut out);
            }
        }

        // 2. Authentic Prospector Saloon entrance hook:
        //    Entering `GSProspectorSaloonInterior` while Joe Cobb & Trudy are alive and the
        //    argument hasn't played yet triggers `GSJoeCobbTriggerRef`'s real `SCDA` script
        //    (`GSJoeCobbTriggerScript::Begin OnTriggerEnter player`), firing Joe Cobb vs. Trudy!
        if scene.name.eq_ignore_ascii_case("GSProspectorSaloonInterior")
            && !rpg.saloon_argument_seen
            && !rpg.joe_cobb_killed
            && !rpg.gunfight_started
            && !rpg.evil_raid_started
            && !rpg.disabled_refs.contains(&REF_JOE_COBB_TRIGGER)
        {
            if let Some(tv) = scene
                .triggers
                .iter()
                .find(|t| t.form_id == REF_JOE_COBB_TRIGGER || t.edid.eq_ignore_ascii_case("GSJoeCobbTriggerRef"))
                .cloned()
            {
                let has_cobb = scene.actors.iter().any(|a| a.form_id == REF_JOE_COBB_SALOON);
                let has_trudy = scene.actors.iter().any(|a| a.form_id == REF_TRUDY_SALOON);
                if has_cobb && has_trudy {
                    self.trigger_inside
                        .entry(tv.form_id)
                        .or_default()
                        .insert(PLAYER_REF_ID);
                    self.dispatch_trigger_block(
                        &tv,
                        BLOCK_ON_TRIGGER_ENTER,
                        PLAYER_REF_ID,
                        None,
                        scene,
                        esm,
                        rpg,
                        radiant,
                        runtimes,
                        player_pos,
                        hour,
                        0.0,
                        &mut out,
                    );
                }
            }
        }

        // 3. Immediately start any queued scene speech line so entry scenes begin seamlessly.
        self.step_scene_dialogue(0.0, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);

        out
    }

    /// Advance the live Script Director by `dt` seconds:
    /// - Evaluates exact 3D `TriggerVolume` enter/inside/leave transitions every frame
    /// - Ticks active `QUST` `Begin GameMode` scripts at `4 Hz` (`0.25s`) with accurate `GetSecondsPassed`
    /// - Advances multi-NPC `Say` / `SayTo` scenes with smooth speaker/target facing & `TCLT` chaining
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f32,
        hour: f32,
        player_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
    ) -> DirectorTickOutput {
        let dt = dt.clamp(0.0, 0.25);
        let mut out = DirectorTickOutput::default();

        // Decay active IMOD timers
        self.active_imods.retain(|_, rem| {
            *rem -= dt;
            *rem > 0.0
        });

        // 1. Live `XPRM` Trigger Volume containment detector (Player + active scene actors)
        self.step_trigger_volumes(dt, hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 2. 4 Hz `Begin GameMode` tick for active quests + scripted cell refs
        self.tick_accum += dt;
        const GAME_MODE_STEP: f32 = 0.25;
        if self.tick_accum >= GAME_MODE_STEP {
            let seconds_passed = self.tick_accum;
            self.tick_accum = 0.0;
            self.total_ticks += 1;
            self.refresh_active_quests(esm, rpg);

            // Tick active `QUST::SCRI` `GameMode` scripts
            let qids = self.active_quest_ids.clone();
            for qid in qids {
                let Some(qrec) = esm.quests.get(&qid) else {
                    continue;
                };
                let Some(sid) = qrec.script_id else {
                    continue;
                };
                let Some(sc) = esm.scripts.get(&sid) else {
                    continue;
                };
                let ctx = self.build_context(
                    qid,
                    qid,
                    qid,
                    player_pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    seconds_passed,
                    Some(BLOCK_GAME_MODE),
                    None,
                    None,
                    PLAYER_REF_ID,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, &mut out);
            }
        }

        // 3. Advance active multi-NPC `Say` / `SayTo` scene lines + facing + `SayToDone`
        self.step_scene_dialogue(dt, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);

        // 4. Post-argument Joe Cobb exit walk inside Prospector Saloon
        if self.saloon_cobb_exit_walk && scene.name.eq_ignore_ascii_case("GSProspectorSaloonInterior")
        {
            if let Some(cobb_idx) = scene
                .actors
                .iter()
                .position(|a| a.form_id == REF_JOE_COBB_SALOON)
            {
                if let Some(door) = scene.doors.first() {
                    let rt = &mut runtimes[cobb_idx];
                    if rt.is_alive_active() {
                        let to_door = Vec3::new(
                            door.pos.x - rt.pos.x,
                            door.pos.y - rt.pos.y,
                            0.0,
                        );
                        let dist = to_door.length();
                        if dist > 48.0 {
                            let desired_yaw = actor_facing_yaw_rad(to_door.x, to_door.y, false);
                            rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, dt * 6.0);
                            let step = (88.0 * dt).min(dist - 40.0);
                            let nx = to_door.x / dist;
                            let ny = to_door.y / dist;
                            rt.pos.x += nx * step;
                            rt.pos.y += ny * step;
                            rt.state = ActorAiState::Walk;
                            rt.update_aabb_public(&scene.actors[cobb_idx]);
                        } else {
                            rt.state = ActorAiState::Idle;
                            self.saloon_cobb_exit_walk = false;
                        }
                    }
                }
            }
        }

        out
    }

    /// Dispatch `Begin OnActivate` on a scripted object/actor/activator reference.
    #[allow(clippy::too_many_arguments)]
    pub fn on_activate(
        &mut self,
        ref_id: u32,
        base_id: u32,
        activator_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        let Some(sid) = esm.resolve_object_script(base_id) else {
            return out;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            return out;
        };
        let self_pos = self
            .find_ref_pos(ref_id, scene, runtimes)
            .unwrap_or(player_pos);
        let ctx = self.build_context(
            ref_id,
            ref_id,
            base_id,
            self_pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(BLOCK_ON_ACTIVATE),
            Some(activator_id),
            None,
            activator_id,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, &mut out);
        out
    }

    /// Dispatch `Begin OnDeath` when an actor (e.g. Ringo, Joe Cobb, Trudy, Sunny, Geckos) dies!
    #[allow(clippy::too_many_arguments)]
    pub fn on_death(
        &mut self,
        victim_ref_id: u32,
        victim_base_id: u32,
        killer_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        let Some(sid) = esm.resolve_object_script(victim_base_id) else {
            return out;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            return out;
        };
        let self_pos = self
            .find_ref_pos(victim_ref_id, scene, runtimes)
            .unwrap_or(player_pos);
        let ctx = self.build_context(
            victim_ref_id,
            victim_ref_id,
            victim_base_id,
            self_pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(BLOCK_ON_DEATH),
            Some(killer_id),
            None,
            killer_id,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, &mut out);
        out
    }

    /// Dispatch `Begin OnHit` (and `Begin OnHitWith` when a weapon FormID is provided) on weapon hit!
    #[allow(clippy::too_many_arguments)]
    pub fn on_hit(
        &mut self,
        victim_ref_id: u32,
        victim_base_id: u32,
        attacker_id: u32,
        weapon_id: Option<u32>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        let Some(sid) = esm.resolve_object_script(victim_base_id) else {
            return out;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            return out;
        };
        let self_pos = self
            .find_ref_pos(victim_ref_id, scene, runtimes)
            .unwrap_or(player_pos);
        let ctx_hit = self.build_context(
            victim_ref_id,
            victim_ref_id,
            victim_base_id,
            self_pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(BLOCK_ON_HIT),
            Some(attacker_id),
            None,
            attacker_id,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx_hit);
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, &mut out);

        if let Some(wid) = weapon_id {
            let ctx_with = self.build_context(
                victim_ref_id,
                victim_ref_id,
                victim_base_id,
                self_pos.to_array(),
                player_pos,
                scene,
                runtimes,
                hour,
                0.0,
                Some(BLOCK_ON_HIT_WITH),
                Some(wid),
                None,
                attacker_id,
            );
            let rep2 = ScriptVm::execute_script_record(sc, esm, rpg, ctx_with);
            self.apply_report(rep2, scene, esm, rpg, radiant, runtimes, &mut out);
        }
        out
    }

    /// Manually enqueue a `Say` / `SayTo` / `StartConversation` request onto the live scene queue.
    pub fn enqueue_say_request(&mut self, req: SayRequest, scene: &Scene, esm: &EsmIndex) -> bool {
        if let Some(line) = resolve_scene_line(&req, scene, esm) {
            self.scene_queue.push_back(line);
            true
        } else {
            false
        }
    }

    /// Immediately advance/start the next queued `Say`/`SayTo` scene line (useful in tests & live tick).
    #[allow(clippy::too_many_arguments)]
    fn step_scene_dialogue(
        &mut self,
        dt: f32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
        out: &mut DirectorTickOutput,
    ) {
        if self.current_scene_line.is_none() {
            if let Some(next) = self.scene_queue.pop_front() {
                self.current_scene_line = Some(next);
            }
        }

        let mut finished_line: Option<ActiveSceneLine> = None;

        if let Some(line) = self.current_scene_line.as_mut() {
            if !line.started {
                line.started = true;
                self.total_scenes_played += 1;
                out.speech_starts.push(SceneSpeechStartEvent {
                    speaker_ref_id: line.speaker_ref_id,
                    speaker_name: line.speaker_name.clone(),
                    target_ref_id: line.target_ref_id,
                    topic_id: line.topic_id,
                    info_form_id: line.info_form_id,
                    response_num: line.response_num,
                    quest_edid: line.quest_edid.clone(),
                    voice_type: line.voice_type.clone(),
                    text: line.text.clone(),
                    duration_secs: line.duration_secs,
                });
            }

            // Smoothly orient speaker toward target (and target toward speaker!) in 3D!
            if let Some(spk_idx) = scene
                .actors
                .iter()
                .position(|a| a.form_id == line.speaker_ref_id)
            {
                let target_pos = line
                    .target_ref_id
                    .and_then(|tid| {
                        if tid == PLAYER_REF_ID {
                            Some(player_pos)
                        } else {
                            scene
                                .actors
                                .iter()
                                .position(|a| a.form_id == tid)
                                .map(|idx| runtimes[idx].pos)
                        }
                    })
                    .unwrap_or(player_pos);
                let spk_pos = runtimes[spk_idx].pos;
                let dx = target_pos.x - spk_pos.x;
                let dy = target_pos.y - spk_pos.y;
                if dx * dx + dy * dy > 1.0 {
                    let desired =
                        actor_facing_yaw_rad(dx, dy, scene.actors[spk_idx].is_creature);
                    let turn = if dt > 0.0 { dt * 6.5 } else { 1.0 };
                    runtimes[spk_idx].yaw_rad =
                        slerp_yaw_rad(runtimes[spk_idx].yaw_rad, desired, turn);
                }

                if let Some(tgt_id) = line.target_ref_id {
                    if let Some(tgt_idx) = scene.actors.iter().position(|a| a.form_id == tgt_id) {
                        let tpos = runtimes[tgt_idx].pos;
                        let tdx = spk_pos.x - tpos.x;
                        let tdy = spk_pos.y - tpos.y;
                        if tdx * tdx + tdy * tdy > 1.0 {
                            let desired =
                                actor_facing_yaw_rad(tdx, tdy, scene.actors[tgt_idx].is_creature);
                            let turn = if dt > 0.0 { dt * 6.0 } else { 1.0 };
                            runtimes[tgt_idx].yaw_rad =
                                slerp_yaw_rad(runtimes[tgt_idx].yaw_rad, desired, turn);
                        }
                    }
                }
            }

            line.elapsed_secs += dt;
            if line.elapsed_secs >= line.duration_secs {
                finished_line = self.current_scene_line.take();
            }
        }

        if let Some(done) = finished_line {
            // 1. Run `INFO` result scripts for the finished scene line
            let self_pos = self
                .find_ref_pos(done.speaker_ref_id, scene, runtimes)
                .unwrap_or(player_pos);
            for rs in &done.result_scripts {
                let ctx = self.build_context(
                    done.speaker_ref_id,
                    done.speaker_ref_id,
                    done.speaker_base_id,
                    self_pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    0.0,
                    None,
                    None,
                    None,
                    PLAYER_REF_ID,
                );
                let rep = ScriptVm::execute_compiled(rs, esm, rpg, &ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, out);
            }

            // 2. Fire `Begin SayToDone <topic_id>` on the speaker's script if attached
            if let Some(sid) = esm.resolve_object_script(done.speaker_base_id) {
                if let Some(sc) = esm.scripts.get(&sid) {
                    let ctx = self.build_context(
                        done.speaker_ref_id,
                        done.speaker_ref_id,
                        done.speaker_base_id,
                        self_pos.to_array(),
                        player_pos,
                        scene,
                        runtimes,
                        hour,
                        0.0,
                        Some(BLOCK_SAY_TO_DONE),
                        Some(done.topic_id),
                        None,
                        done.target_ref_id.unwrap_or(PLAYER_REF_ID),
                    );
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, out);
                }
            }

            // 3. Chain `TCLT` linked reply topic for `StartConversation` (e.g. `GSJoeCobbIntro` -> `GSTrudyToJoe`!)
            if done.kind == SayKind::StartConversation && !done.linked_topics.is_empty() {
                let next_topic = done.linked_topics[0];
                let next_speaker = done.target_ref_id.unwrap_or(done.speaker_ref_id);
                let next_target = Some(done.speaker_ref_id);
                let req = SayRequest {
                    kind: SayKind::StartConversation,
                    speaker_ref_id: next_speaker,
                    target_ref_id: next_target,
                    topic_id: next_topic,
                };
                self.enqueue_say_request(req, scene, esm);
            }

            // 4. Mark Prospector Saloon argument complete once Trudy replies (`GSTrudyToJoe`)
            //    and start Joe Cobb's storm-off walk toward the front door!
            if done.topic_id == DIAL_TRUDY_TO_JOE {
                rpg.saloon_argument_seen = true;
                self.saloon_cobb_exit_walk = true;
            }

            // Immediately start the next queued line on the same tick for zero-gap cadence
            if self.current_scene_line.is_none() && !self.scene_queue.is_empty() {
                self.step_scene_dialogue(0.0, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_trigger_volumes(
        &mut self,
        dt: f32,
        hour: f32,
        player_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        out: &mut DirectorTickOutput,
    ) {
        if scene.triggers.is_empty() {
            return;
        }
        // Snapshot active actor positions once per frame (`PLAYER_REF_ID` + active scene actors)
        let mut occupants_pool: Vec<(u32, Option<u32>, Vec3)> =
            Vec::with_capacity(scene.actors.len() + 1);
        occupants_pool.push((PLAYER_REF_ID, Some(0x0000_0007), player_pos));
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            if rt.is_alive_active() {
                occupants_pool.push((a.form_id, Some(a.base_id), rt.pos));
            }
        }

        for tv in &scene.triggers {
            if rpg.disabled_refs.contains(&tv.form_id) {
                continue;
            }
            let prev = self.trigger_inside.entry(tv.form_id).or_default().clone();
            let mut now_inside: HashSet<u32> = HashSet::new();
            let mut entered: Vec<(u32, Option<u32>)> = Vec::new();
            let mut stayed: Vec<(u32, Option<u32>)> = Vec::new();

            for &(actor_id, base_id, pos) in &occupants_pool {
                if tv.contains_actor(pos) {
                    now_inside.insert(actor_id);
                    if !prev.contains(&actor_id) {
                        entered.push((actor_id, base_id));
                    } else {
                        stayed.push((actor_id, base_id));
                    }
                }
            }
            let left: Vec<u32> = prev
                .iter()
                .copied()
                .filter(|id| !now_inside.contains(id))
                .collect();

            self.trigger_inside.insert(tv.form_id, now_inside);

            for (actor_id, base_id) in entered {
                self.dispatch_trigger_block(
                    tv,
                    BLOCK_ON_TRIGGER_ENTER,
                    actor_id,
                    base_id,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                    dt,
                    out,
                );
            }
            for (actor_id, base_id) in stayed {
                self.dispatch_trigger_block(
                    tv,
                    BLOCK_ON_TRIGGER,
                    actor_id,
                    base_id,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                    dt,
                    out,
                );
            }
            for actor_id in left {
                self.dispatch_trigger_block(
                    tv,
                    BLOCK_ON_TRIGGER_LEAVE,
                    actor_id,
                    None,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                    dt,
                    out,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_trigger_block(
        &mut self,
        tv: &crate::scene::TriggerVolume,
        block_type: u16,
        actor_id: u32,
        actor_base_id: Option<u32>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
        dt: f32,
        out: &mut DirectorTickOutput,
    ) {
        let Some(sc) = esm.scripts.get(&tv.script_id) else {
            return;
        };
        let ctx = self.build_context(
            tv.form_id,
            tv.form_id,
            tv.base_id,
            tv.pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            dt,
            Some(block_type),
            Some(actor_id),
            actor_base_id,
            actor_id,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if rep.blocks_entered > 0 {
            self.total_triggers_fired += 1;
            out.triggers_fired += 1;
        }
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, out);
    }

    fn refresh_active_quests(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        self.active_quest_ids.clear();
        for q in &rpg.quests {
            if !q.completed && !self.active_quest_ids.contains(&q.quest_id) {
                self.active_quest_ids.push(q.quest_id);
            }
        }
        // Always include core Goodsprings ambient quests if present in ESM
        for edid in ["VFreeformGoodsprings", "VMS16", "VMS16b"] {
            if let Some(q) = esm.find_quest_by_edid(edid) {
                if !self.active_quest_ids.contains(&q.form_id) {
                    self.active_quest_ids.push(q.form_id);
                }
            }
        }
    }

    fn find_ref_pos(&self, ref_id: u32, scene: &Scene, runtimes: &[ActorRuntime]) -> Option<Vec3> {
        if let Some(idx) = scene.actors.iter().position(|a| a.form_id == ref_id) {
            return Some(runtimes[idx].pos);
        }
        if let Some(m) = scene.markers.iter().find(|m| m.form_id == ref_id) {
            return Some(m.pos);
        }
        if let Some(a) = scene.activators.iter().find(|a| a.form_id == ref_id) {
            return Some(a.pos);
        }
        if let Some(d) = scene.doors.iter().find(|d| d.form_id == ref_id) {
            return Some(d.pos);
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn build_context(
        &self,
        owner_id: u32,
        self_ref_id: u32,
        self_base_id: u32,
        self_pos: [f32; 3],
        player_pos: Vec3,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        hour: f32,
        seconds_passed: f32,
        block_filter: Option<u16>,
        event_param_id: Option<u32>,
        event_param_base_id: Option<u32>,
        action_ref_id: u32,
    ) -> ScriptContext {
        let mut talking_refs = Vec::new();
        if let Some(l) = &self.current_scene_line {
            talking_refs.push(l.speaker_ref_id);
        }
        let mut combat_refs = Vec::new();
        let mut alerted_refs = Vec::new();
        let mut actor_positions = Vec::with_capacity(scene.actors.len());
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            actor_positions.push((a.form_id, rt.pos.to_array()));
            if rt.is_alive_active() && rt.hostile {
                combat_refs.push((a.form_id, PLAYER_REF_ID));
                alerted_refs.push(a.form_id);
            }
        }
        let active_imods: Vec<u32> = self.active_imods.keys().copied().collect();
        ScriptContext {
            owner_id,
            self_ref_id,
            self_base_id,
            current_cell_id: scene.cell_form_id,
            current_worldspace_id: if scene.is_interior { None } else { Some(0x000D_A726) },
            current_hour: hour,
            block_filter,
            event_param_id,
            event_param_base_id,
            action_ref_id,
            seconds_passed,
            last_button_pressed: self.last_button_pressed,
            self_pos,
            player_pos: player_pos.to_array(),
            actor_positions,
            talking_refs,
            combat_refs,
            alerted_refs,
            active_imods,
            controls_disabled: self.controls_disabled,
            rng_seed: (self.total_ticks as u32).wrapping_mul(0x9E37_79B9) ^ owner_id,
            stage_recursion_depth: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_report(
        &mut self,
        rep: ScriptExecReport,
        scene: &Scene,
        esm: &EsmIndex,
        _rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        out: &mut DirectorTickOutput,
    ) {
        if rep.blocks_entered > 0 {
            self.total_blocks_executed += rep.blocks_entered as u64;
            out.blocks_executed += rep.blocks_entered;
        }
        if !rep.unknown_opcodes.is_empty() {
            self.unknown_opcode_count += rep.unknown_opcodes.len() as u64;
            out.unknown_opcodes.extend(rep.unknown_opcodes);
        }
        if rep.consumed_button_press {
            self.last_button_pressed = None;
        }
        if let Some(dis) = rep.controls_disabled {
            self.controls_disabled = dis;
        }
        for (imod_id, apply) in rep.imod_events {
            if apply {
                self.active_imods.insert(imod_id, 2.5);
            } else {
                self.active_imods.remove(&imod_id);
            }
        }
        for mid in rep.queued_messages {
            self.pending_mesg_queue.push_back(mid);
            out.queued_messages.push(mid);
        }
        for (actor_ref, pkg_opt) in rep.script_packages {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                radiant.set_override_package(idx, pkg_opt);
            }
        }
        for actor_ref in rep.disabled_refs {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                if runtimes[idx].state != ActorAiState::Dead {
                    runtimes[idx].state = ActorAiState::Inactive;
                    runtimes[idx].hostile = false;
                }
            }
        }
        for actor_ref in rep.enabled_refs {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                if runtimes[idx].state == ActorAiState::Inactive {
                    runtimes[idx].state = ActorAiState::Idle;
                    runtimes[idx].update_aabb_public(&scene.actors[idx]);
                }
            }
        }
        for (actor_ref, dest_ref) in rep.moved_refs {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                if let Some(dest_pos) = self.find_ref_pos(dest_ref, scene, runtimes) {
                    runtimes[idx].pos = dest_pos;
                    runtimes[idx].update_aabb_public(&scene.actors[idx]);
                }
            }
        }
        for (actor_ref, axis, val) in rep.set_positions {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                match axis {
                    b'X' => runtimes[idx].pos.x = val,
                    b'Y' => runtimes[idx].pos.y = val,
                    _ => runtimes[idx].pos.z = val,
                }
                runtimes[idx].update_aabb_public(&scene.actors[idx]);
            }
        }
        for (attacker_ref, _target_ref) in rep.combat_starts {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == attacker_ref) {
                if runtimes[idx].is_alive_active() {
                    runtimes[idx].hostile = true;
                }
            }
        }
        for stop_ref in rep.combat_stops {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == stop_ref) {
                runtimes[idx].hostile = false;
            }
        }
        for req in rep.say_requests {
            self.enqueue_say_request(req, scene, esm);
        }
        for delta in rep.reputation_changes {
            let banner = build_reputation_banner(esm, &delta);
            out.reputation_banners.push(banner);
        }
        out.sounds.extend(rep.sounds);
        out.toasts.extend(rep.messages);
    }
}

/// Resolve a `Say` / `SayTo` / `StartConversation` request against real `EsmIndex::dialogue()`.
fn resolve_scene_line(req: &SayRequest, scene: &Scene, esm: &EsmIndex) -> Option<ActiveSceneLine> {
    let dlg = esm.dialogue();
    let topic_infos = dlg.topic_infos.get(&req.topic_id)?;
    if topic_infos.is_empty() {
        return None;
    }

    let (speaker_base_id, speaker_name, is_creature) = scene
        .actors
        .iter()
        .find(|a| a.form_id == req.speaker_ref_id)
        .map(|a| (a.base_id, a.name.clone(), a.is_creature))
        .unwrap_or_else(|| {
            if let Some(n) = esm.npcs.get(&req.speaker_ref_id) {
                (n.form_id, n.full_name.clone(), false)
            } else {
                (req.speaker_ref_id, format!("NPC 0x{:08x}", req.speaker_ref_id), false)
            }
        });

    // Prefer an INFO matching speaker's base_id, falling back to first non-empty INFO in topic.
    let info = topic_infos
        .iter()
        .map(|&idx| &dlg.infos[idx])
        .find(|i| i.speaker_id == Some(speaker_base_id) && !i.responses.is_empty())
        .or_else(|| {
            topic_infos
                .iter()
                .map(|&idx| &dlg.infos[idx])
                .find(|i| !i.responses.is_empty())
        })?;

    let text = info.responses.join(" ");
    let response_num = info.response_numbers.first().copied().unwrap_or(1);
    let quest_edid = esm
        .quests
        .get(&info.quest_id)
        .map(|q| q.edid.clone())
        .unwrap_or_default();
    let voice_type = esm
        .resolve_actor_voice_type(speaker_base_id, is_creature)
        .map(|s| s.to_string());
    let duration_secs = ((text.len() as f32) * 0.055).clamp(2.5, 5.2);

    Some(ActiveSceneLine {
        kind: req.kind.clone(),
        speaker_ref_id: req.speaker_ref_id,
        speaker_base_id,
        speaker_name,
        target_ref_id: req.target_ref_id,
        topic_id: req.topic_id,
        info_form_id: info.form_id,
        response_num,
        quest_edid,
        voice_type,
        text,
        duration_secs,
        elapsed_secs: 0.0,
        result_scripts: info.result_scripts.clone(),
        linked_topics: info.linked_topics.clone(),
        started: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{
        DialogueDatabase, DialogueInfo, DialogueTopic, ReputationRecord, ScriptRecord,
    };
    use openbryo_formats::math::{Aabb, Mat3, Transform};
    use crate::actors::{ActorInstance, ActorRaidRole, FactionGroup};
    use crate::physics::SpatialCollider;
    use crate::scene::{CameraSpawn, SceneStats, TriggerVolume};
    use std::path::PathBuf;

    fn make_actor(fid: u32, base_id: u32, name: &str, pos: Vec3) -> ActorInstance {
        ActorInstance {
            form_id: fid,
            base_id,
            race_id: None,
            name: name.to_string(),
            edid: name.to_string(),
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
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 110.0),
            },
            local_height: 110.0,
            aabb: Aabb {
                min: pos.sub(Vec3::new(20.0, 20.0, 0.0)),
                max: pos.add(Vec3::new(20.0, 20.0, 110.0)),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn reputation_4x4_matrix_covers_all_canonical_titles_and_banners() {
        assert_eq!(reputation_title(0, 0), ("Neutral", "中立"));
        assert_eq!(reputation_title(1, 0), ("Accepted", "受接纳"));
        assert_eq!(reputation_title(2, 0), ("Liked", "受喜爱"));
        assert_eq!(reputation_title(3, 0), ("Idolized", "受崇拜"));
        assert_eq!(reputation_title(0, 1), ("Shunned", "被排斥"));
        assert_eq!(reputation_title(1, 1), ("Mixed", "毁誉参半"));
        assert_eq!(reputation_title(2, 1), ("Smiling Troublemaker", "笑面捣蛋鬼"));
        assert_eq!(reputation_title(3, 1), ("Good-Natured Rascal", "善良恶棍"));
        assert_eq!(reputation_title(0, 2), ("Hated", "遭憎恨"));
        assert_eq!(reputation_title(2, 2), ("Merciful Thug", "仁慈暴徒"));
        assert_eq!(reputation_title(3, 2), ("Dark Hero", "暗黑英雄"));
        assert_eq!(reputation_title(0, 3), ("Vilified", "遭唾弃"));
        assert_eq!(reputation_title(2, 3), ("Soft-Hearted Devil", "心软恶魔"));
        assert_eq!(reputation_title(3, 3), ("Wild Child", "狂野之子"));

        let esm = EsmIndex::from_parts(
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
        .with_reputations(HashMap::from([(
            REPU_GOODSPRINGS_ID,
            ReputationRecord {
                form_id: REPU_GOODSPRINGS_ID,
                edid: "RepNVGoodsprings".into(),
                full_name: "Goodsprings".into(),
                icon: String::new(),
                positive_threshold: 15.0,
                negative_threshold: 15.0,
            },
        )]));

        let mut rpg = RpgState::default();
        let banner = apply_faction_reputation(&esm, &mut rpg, REPU_GOODSPRINGS_ID, true, 15.0);
        assert_eq!(banner.title_en, "Idolized");
        assert_eq!(banner.title_zh, "受崇拜");
        assert!(banner.tier_changed);
        assert_eq!(banner.fame_tier, 3);
    }

    #[test]
    fn script_director_trigger_enter_chains_saloon_startconversation_and_facing() {
        let mut dlg = DialogueDatabase::default();
        dlg.topics.insert(
            DIAL_JOE_COBB_INTRO,
            DialogueTopic {
                form_id: DIAL_JOE_COBB_INTRO,
                edid: "GSJoeCobbIntro".into(),
                full_name: String::new(),
                dialogue_type: 1,
                flags: 0,
            },
        );
        dlg.topics.insert(
            DIAL_TRUDY_TO_JOE,
            DialogueTopic {
                form_id: DIAL_TRUDY_TO_JOE,
                edid: "GSTrudyToJoe".into(),
                full_name: String::new(),
                dialogue_type: 1,
                flags: 0,
            },
        );
        dlg.infos.push(DialogueInfo {
            form_id: 0x0010_5219,
            dial_id: DIAL_JOE_COBB_INTRO,
            quest_id: 0,
            prompt_override: None,
            responses: vec!["Look Trudy, hand over Ringo and nobody gets hurt.".into()],
            response_numbers: vec![1],
            conditions: Vec::new(),
            linked_topics: vec![DIAL_TRUDY_TO_JOE],
            speaker_id: Some(0x0010_4C67),
            result_scripts: Vec::new(),
        });
        dlg.infos.push(DialogueInfo {
            form_id: 0x0010_5218,
            dial_id: DIAL_TRUDY_TO_JOE,
            quest_id: 0,
            prompt_override: None,
            responses: vec!["Get out of my saloon, Joe Cobb!".into()],
            response_numbers: vec![1],
            conditions: Vec::new(),
            linked_topics: Vec::new(),
            speaker_id: Some(0x0010_4C6C),
            result_scripts: Vec::new(),
        });
        dlg.topic_infos.insert(DIAL_JOE_COBB_INTRO, vec![0]);
        dlg.topic_infos.insert(DIAL_TRUDY_TO_JOE, vec![1]);

        let trigger_scda = hex_bytes(
            "1d000000 \
             10000b00 1a00 72000000 0100 720200 \
             16002300 0500 1f00 207301002030203d3d20720100584210050001007202002030203d3d202626 \
             15000700 730100 0200 2031 \
             1c000100 56101800 0600 720300 720400 720100 720300 6e00000000 6e00000000 \
             15000a00 720500 730a00 0200 2031 \
             22100200 0000 \
             bb110000 \
             19000000 \
             11000000",
        );
        let mut scripts = HashMap::new();
        scripts.insert(
            0x0010_521F,
            ScriptRecord {
                form_id: 0x0010_521F,
                edid: "GSJoeCobbTriggerScript".into(),
                script_type: 0,
                ref_count: 5,
                compiled_size: trigger_scda.len() as u32,
                var_count: 1,
                bytecode: trigger_scda,
                vars: Vec::new(),
                refs: vec![
                    REF_JOE_COBB_SALOON,
                    PLAYER_REF_ID,
                    REF_TRUDY_SALOON,
                    DIAL_JOE_COBB_INTRO,
                    0x0010_4EAE,
                ],
            },
        );
        let esm = EsmIndex::from_parts(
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
            scripts,
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            Some(dlg),
        );

        let cobb = make_actor(REF_JOE_COBB_SALOON, 0x0010_4C67, "Joe Cobb", Vec3::new(-341.0, -257.0, 3456.0));
        let trudy = make_actor(REF_TRUDY_SALOON, 0x0010_4C6C, "Trudy", Vec3::new(-336.0, -171.0, 3456.0));
        let scene = Scene {
            name: "GSProspectorSaloonInterior".into(),
            display_name: "Prospector Saloon".into(),
            cell_form_id: Some(0x0010_6185),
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
            actors: vec![cobb, trudy],
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: vec![TriggerVolume {
                form_id: REF_JOE_COBB_TRIGGER,
                base_id: 0x0010_521D,
                edid: "GSJoeCobbTriggerRef".into(),
                base_edid: "GSJoeCobbTrigger".into(),
                script_id: 0x0010_521F,
                pos: Vec3::new(-225.9, -255.9, 3570.0),
                rot: [0.0, 0.0, 0.0],
                half_extents: [143.5, 598.2, 110.0],
                prim_type: 1,
            }],
            building_footprints: Vec::new(),
            water: None,
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(-225.0, -255.0, 3560.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let mut rpg = RpgState::default();
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();

        // Entering the saloon automatically starts Joe Cobb's opening line!
        let enter_out = dir.on_enter_cell(
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::new(-225.0, -255.0, 3456.0),
            14.0,
        );
        assert_eq!(enter_out.triggers_fired, 1);
        assert_eq!(enter_out.speech_starts.len(), 1);
        assert_eq!(enter_out.speech_starts[0].speaker_name, "Joe Cobb");
        assert!(dir.is_talking(REF_JOE_COBB_SALOON));
        assert!(!dir.is_talking(REF_TRUDY_SALOON));

        // Advancing time past Joe Cobb's line automatically chains via `TCLT` to Trudy's reply!
        let mut trudy_spoke = false;
        for _ in 0..30 {
            let step_out = dir.step(
                0.25,
                14.0,
                Vec3::new(-225.0, -255.0, 3456.0),
                &scene,
                &esm,
                &mut rpg,
                &mut radiant,
                &mut runtimes,
            );
            if step_out.speech_starts.iter().any(|s| s.speaker_name == "Trudy") {
                trudy_spoke = true;
            }
        }
        assert!(trudy_spoke, "Trudy must automatically reply to Joe Cobb via TCLT");
        assert!(rpg.saloon_argument_seen, "saloon argument completion flag must set");
    }

    #[test]
    fn script_director_dispatches_trigger_leave_activate_hit_and_death_blocks() {
        // Synthetic multi-block SCDA with:
        //  - Begin OnTriggerLeave (0x001B): Set local[1] to 1
        //  - Begin OnActivate     (0x0002): Set local[2] to 2
        //  - Begin OnHit          (0x0008): Set local[3] to 3
        //  - Begin OnDeath        (0x000A): Set local[4] to 4
        let make_block = |btype: u16, var_idx: u16, digit: u8| -> Vec<u8> {
            let mut body = Vec::new();
            // OP_SET (0x0015), slen=7, 's', var_idx:u16, expr_len=2, ' ', digit
            body.extend_from_slice(&0x0015u16.to_le_bytes());
            body.extend_from_slice(&7u16.to_le_bytes());
            body.push(b's');
            body.extend_from_slice(&var_idx.to_le_bytes());
            body.extend_from_slice(&2u16.to_le_bytes());
            body.push(b' ');
            body.push(digit);
            // OP_END (0x0011), slen=0
            body.extend_from_slice(&0x0011u16.to_le_bytes());
            body.extend_from_slice(&0u16.to_le_bytes());

            let mut out = Vec::new();
            out.extend_from_slice(&0x0010u16.to_le_bytes()); // OP_BEGIN
            out.extend_from_slice(&6u16.to_le_bytes());
            out.extend_from_slice(&btype.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
            out
        };
        let mut scda = vec![0x1D, 0x00, 0x00, 0x00];
        scda.extend_from_slice(&make_block(BLOCK_ON_TRIGGER_LEAVE, 1, b'1'));
        scda.extend_from_slice(&make_block(BLOCK_ON_ACTIVATE, 2, b'2'));
        scda.extend_from_slice(&make_block(BLOCK_ON_HIT, 3, b'3'));
        scda.extend_from_slice(&make_block(BLOCK_ON_DEATH, 4, b'4'));

        let mut scripts = HashMap::new();
        scripts.insert(
            0x0099_0001,
            ScriptRecord {
                form_id: 0x0099_0001,
                edid: "MultiEventScript".into(),
                script_type: 0,
                ref_count: 0,
                compiled_size: scda.len() as u32,
                var_count: 4,
                bytecode: scda,
                vars: Vec::new(),
                refs: Vec::new(),
            },
        );
        let mut npcs = HashMap::new();
        npcs.insert(
            0x0099_0010,
            openbryo_formats::esm::NpcRecord {
                form_id: 0x0099_0010,
                edid: "TestVictim".into(),
                full_name: "Ringo".into(),
                is_female: false,
                level: 1,
                base_health: 50,
                aggression: 0,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: Some(0x0099_0001),
            },
        );
        let esm = EsmIndex::from_parts(
            PathBuf::new(),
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
            scripts,
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        );
        let actor = make_actor(0x0099_0020, 0x0099_0010, "Ringo", Vec3::new(0.0, 0.0, 0.0));
        let scene = Scene {
            name: "TestCell".into(),
            display_name: "TestCell".into(),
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
            doors: Vec::new(),
            actors: vec![actor],
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: vec![TriggerVolume {
                form_id: 0x0099_0030,
                base_id: 0x0099_0010,
                edid: "LeaveTrig".into(),
                base_edid: "LeaveTrigBase".into(),
                script_id: 0x0099_0001,
                pos: Vec3::new(100.0, 100.0, 50.0),
                rot: [0.0; 3],
                half_extents: [60.0, 60.0, 60.0],
                prim_type: 1,
            }],
            building_footprints: Vec::new(),
            water: None,
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let mut rpg = RpgState::default();
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();

        // Step inside trigger, then step outside -> fires OnTriggerLeave!
        let _ = dir.step(0.05, 12.0, Vec3::new(100.0, 100.0, 10.0), &scene, &esm, &mut rpg, &mut radiant, &mut runtimes);
        assert_eq!(rpg.script_locals.get(&(0x0099_0030, 1)), None);
        let _ = dir.step(0.05, 12.0, Vec3::new(500.0, 500.0, 10.0), &scene, &esm, &mut rpg, &mut radiant, &mut runtimes);
        assert_eq!(rpg.script_locals.get(&(0x0099_0030, 1)), Some(&1.0));

        // OnActivate, OnHit, OnDeath
        let _ = dir.on_activate(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 2)), Some(&2.0));
        let _ = dir.on_hit(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, None, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 3)), Some(&3.0));
        let _ = dir.on_death(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 4)), Some(&4.0));
    }
}
