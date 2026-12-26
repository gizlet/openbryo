//! Live event-driven Bethesda Gamebryo `SCDA` Script Director, `XPRM` Trigger Volume
//! detector, multi-NPC `Say`/`SayTo`/`StartConversation` Scene Player, and authentic
//! Fallout: New Vegas `REPU` Faction Reputation matrix.

use std::collections::{HashMap, HashSet, VecDeque};

use openbryo_formats::esm::{CompiledScript, EsmIndex, ImadSample};
use openbryo_formats::factions::{ActorActivity, SpokenResponse, VatsConditionState};
use openbryo_formats::math::Vec3;

use crate::gameplay::TerminalHackSession;
use crate::portal::{describe_cell_id, describe_owner_at_pos, ActorWorldPlacement, PortalNode};
use crate::radiant::{
    apply_actor_gaze_toward, PackageLifecycleKind, PortalTransitionEvent, RadiantAiState,
    RadiantTickEvents,
};
use crate::rpg::{ActiveScriptEffect, ActorAiState, ActorRuntime, DetectionNoiseEvent, DialogueSession, RpgState};
use crate::scene::{DoorCellTarget, Scene};
use crate::script::{
    inspect_scda_blocks, reputation_tier_for_score, CharGenHookRequest, PipBoyRadioCommand,
    PlayBinkRequest, SoundPlayRequest,
    PlayerControlFlags, ReputationDelta, SayKind, SayRequest, ScreenSplatterEvent, ScriptContext,
    ScriptExecReport, ScriptVm, ScriptWeaponFire, SwapTextureEvent, BLOCK_GAME_MODE,
    BLOCK_MENU_MODE, BLOCK_ON_ACTIVATE,
    BLOCK_ON_ACTOR_EQUIP, BLOCK_ON_ADD, BLOCK_ON_COMBAT_END, BLOCK_ON_DEATH,
    FN_ACTIVATE, FN_SET_TALKING_ACTIVATOR_ACTOR,
    BLOCK_ON_DESTRUCTION_STAGE_CHANGE, BLOCK_ON_DROP, BLOCK_ON_EQUIP, BLOCK_ON_HIT,
    BLOCK_ON_HIT_WITH, BLOCK_ON_LOAD, BLOCK_ON_PACKAGE_CHANGE, BLOCK_ON_PACKAGE_DONE,
    BLOCK_ON_PACKAGE_END, BLOCK_ON_PACKAGE_START, BLOCK_ON_START_COMBAT, BLOCK_ON_TRIGGER,
    BLOCK_ON_TRIGGER_ENTER, BLOCK_ON_TRIGGER_LEAVE, BLOCK_ON_UNEQUIP, BLOCK_SAY_TO_DONE,
    BLOCK_SCRIPT_EFFECT_FINISH, BLOCK_SCRIPT_EFFECT_START, BLOCK_SCRIPT_EFFECT_UPDATE,
    PLAYER_REF_ID,
};

/// Well-known Fallout: New Vegas Goodsprings `REPU` FormIDs.
pub const REPU_GOODSPRINGS_ID: u32 = 0x0010_4C22;
pub const REPU_POWDER_GANGERS_ID: u32 = 0x0015_58E6;

/// Zero-FBO aggregated `IMAD` (ImageSpace Modifier) visual parameters sampled each frame.
/// Rendered as lightweight 2D overlay quads + subtle camera wobble on Mali-G31 (0 extra FBO passes!).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImadComposite {
    /// Fullscreen fade color `[r, g, b, a]` (e.g. black/white wake-up fade).
    pub fade_rgba: [f32; 4],
    /// Fullscreen additive/multiplicative tint color `[r, g, b, a]`.
    pub tint_rgba: [f32; 4],
    /// Pure `IMAD`-only fade color (without `IMGS` brightness approximation) for Desktop `POSTFX`.
    pub imad_only_fade_rgba: [f32; 4],
    /// Pure `IMAD`-only tint color (without `IMGS` tint approximation) for Desktop `POSTFX`.
    pub imad_only_tint_rgba: [f32; 4],
    /// Authentic `IMGS` cinematic color grading parameters for Desktop `POSTFX`.
    pub imgs_saturation: f32,
    pub imgs_brightness: f32,
    pub imgs_contrast: f32,
    pub imgs_tint_color: [f32; 3],
    pub imgs_tint_amount: f32,
    /// Lightweight edge-vignette/groggy blur proxy intensity `[0.0..=1.0]`.
    pub blur_strength: f32,
    /// Camera roll/sway wobble intensity `[0.0..=1.0]` (e.g. `Addiction01ISFX` / clinic wake-up).
    pub wobble_strength: f32,
    /// Peripheral dark vignette strength `[0.0..=1.0]`.
    pub vignette_strength: f32,
    /// Subtle crimson screen splatter overlay alpha `[0.0..=1.0]`.
    pub splatter_alpha: f32,
    /// Brief directional/edge hit-shader vignette flash `[0.0..=1.0]` (`TriggerHitShader`).
    pub hit_shader_alpha: f32,
    /// Number of currently active `IMAD` modifiers (plus active `IMGS` / hit shader) on the stack.
    pub active_count: usize,
}

impl Default for ImadComposite {
    fn default() -> Self {
        Self {
            fade_rgba: [0.0; 4],
            tint_rgba: [0.0; 4],
            imad_only_fade_rgba: [0.0; 4],
            imad_only_tint_rgba: [0.0; 4],
            imgs_saturation: 1.0,
            imgs_brightness: 1.0,
            imgs_contrast: 1.0,
            imgs_tint_color: [0.0; 3],
            imgs_tint_amount: 0.0,
            blur_strength: 0.0,
            wobble_strength: 0.0,
            vignette_strength: 0.0,
            splatter_alpha: 0.0,
            hit_shader_alpha: 0.0,
            active_count: 0,
        }
    }
}

/// Generic runtime stack of active `IMAD` records driven by `ApplyImageSpaceModifier` (`0x1191`)
/// and `RemoveImageSpaceModifier` (`0x1192`), persistent `IMGS` ImageSpace (`SetImageSpace`),
/// active magic shader visuals, plus lightweight screen splatter & hit-shader decay.
#[derive(Clone, Debug, Default)]
pub struct ImageSpaceModifierState {
    /// Active `IMAD` FormID -> elapsed seconds since applied.
    pub active: HashMap<u32, f32>,
    /// Deterministic oldest-to-newest application order of active `IMAD` FormIDs.
    order: Vec<u32>,
    /// Persistent active `IMGS` ImageSpace FormID (`SetImageSpace`).
    pub active_image_space: Option<u32>,
    /// Baseline worldspace `WRLD::INAM` ImageSpace FormID (used when no script override is active).
    pub world_image_space: Option<u32>,
    /// Screen splatter intensity `[0.0..=1.0]` & remaining fade duration.
    pub splatter_alpha: f32,
    pub splatter_fade_rate: f32,
    /// Brief hit-shader flash alpha `[0.0..=1.0]` triggered by `TriggerHitShader`.
    pub hit_shader_alpha: f32,
    /// Active `PlayMagicShaderVisuals` timers keyed by `(target_ref, shader_id)` -> remaining secs (`None` = indefinite).
    pub active_magic_shaders: HashMap<(u32, u32), Option<f32>>,
}

impl ImageSpaceModifierState {
    pub fn apply(&mut self, imod_id: u32) {
        if imod_id != 0 {
            self.active.insert(imod_id, 0.0);
            self.order.retain(|&id| id != imod_id);
            self.order.push(imod_id);
        }
    }

    pub fn remove(&mut self, imod_id: u32) {
        if self.active.remove(&imod_id).is_some() {
            self.order.retain(|&id| id != imod_id);
        }
    }

    pub fn is_active(&self, imod_id: u32) -> bool {
        self.active.contains_key(&imod_id)
    }

    /// Active `IMAD` FormIDs in deterministic oldest-to-newest application order.
    pub fn active_ids(&self) -> Vec<u32> {
        self.order.clone()
    }

    /// True if any currently active non-animatable `IMAD` (e.g. a scripted `is_blackout` or
    /// static full-screen hold awaiting `rimod`) produces an opaque fade (`alpha >= 0.90`).
    pub fn has_static_opaque_imad(&self, esm: &EsmIndex) -> bool {
        self.order.iter().any(|id| {
            let Some(rec) = esm.imads.get(id) else {
                return false;
            };
            !rec.animatable && (rec.is_blackout || rec.sample_at(0.0).fade_rgba[3] >= 0.90)
        })
    }

    /// True if any currently active animatable `IMAD` currently produces a fade with
    /// `alpha >= min_alpha`.
    pub fn has_animatable_fade(&self, esm: &EsmIndex, min_alpha: f32) -> bool {
        self.order.iter().any(|id| {
            let Some(&elapsed) = self.active.get(id) else {
                return false;
            };
            let Some(rec) = esm.imads.get(id) else {
                return false;
            };
            rec.animatable && rec.sample_at(elapsed).fade_rgba[3] >= min_alpha
        })
    }

    /// Immediately clear all active animatable `IMAD` fade modifiers (e.g. when the player
    /// skips an opening wake-up fade). Returns `true` if any modifier was removed.
    pub fn skip_animatable_fades(&mut self, esm: &EsmIndex) -> bool {
        let before = self.active.len();
        self.active.retain(|id, &mut elapsed| {
            let Some(rec) = esm.imads.get(id) else {
                return false;
            };
            !(rec.animatable && rec.sample_at(elapsed).fade_rgba[3] > 0.01)
        });
        self.order.retain(|id| self.active.contains_key(id));
        self.active.len() != before
    }

    pub fn set_image_space(&mut self, imgs_id: u32) {
        self.active_image_space = (imgs_id != 0).then_some(imgs_id);
    }

    pub fn set_world_image_space(&mut self, imgs_id: Option<u32>) {
        let prev = self.world_image_space;
        self.world_image_space = imgs_id.filter(|&id| id != 0);
        if self.active_image_space.is_none() || self.active_image_space == prev {
            self.active_image_space = self.world_image_space;
        }
    }

    pub fn trigger_hit_shader(&mut self, intensity: f32) {
        let boost = (intensity.clamp(0.1, 2.0) * 0.45).clamp(0.15, 0.78);
        self.hit_shader_alpha = self.hit_shader_alpha.max(boost);
    }

    pub fn play_magic_shader(&mut self, target_ref: u32, shader_id: u32, duration: f32) {
        if shader_id == 0 {
            return;
        }
        let rem = if duration.is_finite() && duration > 0.0 {
            Some(duration)
        } else {
            None
        };
        self.active_magic_shaders.insert((target_ref, shader_id), rem);
    }

    pub fn stop_magic_shader(&mut self, target_ref: u32, shader_id: u32) {
        self.active_magic_shaders.remove(&(target_ref, shader_id));
    }

    pub fn apply_splatter(&mut self, ev: ScreenSplatterEvent) {
        match ev {
            ScreenSplatterEvent::Trigger { count, duration } => {
                let boost = ((count.max(1) as f32) * 0.22).clamp(0.18, 0.75);
                self.splatter_alpha = (self.splatter_alpha + boost).clamp(0.0, 0.85);
                self.splatter_fade_rate = self.splatter_alpha / duration.max(0.25);
            }
            ScreenSplatterEvent::Clear => {
                self.splatter_alpha = 0.0;
                self.splatter_fade_rate = 0.0;
            }
            ScreenSplatterEvent::Fade { duration } => {
                self.splatter_fade_rate = self.splatter_alpha.max(0.1) / duration.max(0.1);
            }
        }
    }

    /// Advance elapsed timers for all active `IMAD` records; animatable modifiers expire cleanly
    /// when `elapsed >= record.duration`, while static hold modifiers (e.g. `WhiteISFX`) remain
    /// active until explicitly removed via `RemoveImageSpaceModifier`.
    pub fn step(&mut self, dt: f32, esm: &EsmIndex) {
        let dt = dt.max(0.0);
        self.active.retain(|&id, elapsed| {
            *elapsed += dt;
            if let Some(rec) = esm.imads.get(&id) {
                if rec.animatable {
                    let dur = rec.duration.max(0.25);
                    *elapsed < dur
                } else {
                    // Static IMAD (animatable == false): persists until `rimod`
                    true
                }
            } else {
                // Unknown IMAD fallback: auto-expire after 2.5s so screen never sticks
                *elapsed < 2.5
            }
        });
        self.order.retain(|id| self.active.contains_key(id));
        if self.splatter_alpha > 0.0 {
            let rate = if self.splatter_fade_rate > 0.0 {
                self.splatter_fade_rate
            } else {
                0.5
            };
            self.splatter_alpha = (self.splatter_alpha - rate * dt).max(0.0);
        }
        if self.hit_shader_alpha > 0.0 {
            self.hit_shader_alpha = (self.hit_shader_alpha - dt * 2.2).max(0.0);
        }
        self.active_magic_shaders.retain(|_, rem| match rem {
            Some(t) => {
                *t -= dt;
                *t > 0.0
            }
            None => true,
        });
    }

    /// Sample and composite all active `IMAD` curves + `IMGS` ImageSpace + hit-shader flash into one
    /// zero-FBO render payload.
    pub fn composite(&self, esm: &EsmIndex) -> ImadComposite {
        let mut out = ImadComposite {
            imgs_saturation: 1.0,
            imgs_brightness: 1.0,
            imgs_contrast: 1.0,
            splatter_alpha: self.splatter_alpha.max(self.hit_shader_alpha * 0.85),
            hit_shader_alpha: self.hit_shader_alpha,
            vignette_strength: self.hit_shader_alpha * 0.45,
            active_count: self.active.len()
                + usize::from(self.active_image_space.is_some())
                + usize::from(self.hit_shader_alpha > 0.005),
            ..Default::default()
        };
        if let Some(imgs_id) = self.active_image_space {
            if let Some(rec) = esm.imgs.get(&imgs_id) {
                if rec.saturation.is_finite() {
                    out.imgs_saturation = rec.saturation.clamp(0.0, 2.5);
                }
                if rec.brightness.is_finite() {
                    out.imgs_brightness = rec.brightness.clamp(0.25, 2.5);
                }
                if rec.contrast.is_finite() {
                    out.imgs_contrast = rec.contrast.clamp(0.25, 2.5);
                }
                if rec.tint_amount.is_finite() {
                    out.imgs_tint_amount = rec.tint_amount.clamp(0.0, 1.0);
                    out.imgs_tint_color = [
                        rec.tint_color[0].clamp(0.0, 1.0),
                        rec.tint_color[1].clamp(0.0, 1.0),
                        rec.tint_color[2].clamp(0.0, 1.0),
                    ];
                }
                let ta = (rec.tint_amount.clamp(0.0, 1.0) * 0.42).clamp(0.0, 0.55);
                if ta > 0.005 {
                    out.tint_rgba = [
                        rec.tint_color[0].clamp(0.0, 1.0),
                        rec.tint_color[1].clamp(0.0, 1.0),
                        rec.tint_color[2].clamp(0.0, 1.0),
                        ta,
                    ];
                }
                if rec.brightness.is_finite() {
                    if rec.brightness < 0.98 {
                        let dark = ((1.0 - rec.brightness) * 0.55).clamp(0.0, 0.65);
                        if dark > out.fade_rgba[3] {
                            out.fade_rgba = [0.02, 0.02, 0.03, dark];
                        }
                    } else if rec.brightness > 1.05 && out.tint_rgba[3] < 0.02 {
                        let lift = ((rec.brightness - 1.0) * 0.18).clamp(0.0, 0.25);
                        out.tint_rgba = [1.0, 0.96, 0.88, lift];
                    }
                }
                if rec.contrast.is_finite() && rec.contrast > 1.08 {
                    let vig = ((rec.contrast - 1.0) * 0.28).clamp(0.0, 0.35);
                    out.vignette_strength = out.vignette_strength.max(vig);
                }
            }
        }
        for id in &self.order {
            let Some(&elapsed) = self.active.get(id) else {
                continue;
            };
            let sample: ImadSample = if let Some(rec) = esm.imads.get(id) {
                rec.sample_at(elapsed)
            } else {
                ImadSample::default()
            };
            composite_src_over(&mut out.fade_rgba, sample.fade_rgba);
            composite_src_over(&mut out.tint_rgba, sample.tint_rgba);
            composite_src_over(&mut out.imad_only_fade_rgba, sample.fade_rgba);
            composite_src_over(&mut out.imad_only_tint_rgba, sample.tint_rgba);
            out.blur_strength = out.blur_strength.max(sample.blur_strength);
            out.wobble_strength = out.wobble_strength.max(sample.wobble_strength);
            out.vignette_strength = out.vignette_strength.max(sample.vignette_strength);
        }
        out
    }
}

/// Deterministic Porter-Duff source-over blend so newer `IMAD` modifiers cleanly layer on top
/// of older ones (e.g. a later `MQ08AllBlackedOutISFX` always covers an earlier `WhiteISFX`).
#[inline]
fn composite_src_over(dst: &mut [f32; 4], src: [f32; 4]) {
    let sa = src[3].clamp(0.0, 1.0);
    if sa <= 0.001 {
        return;
    }
    let da = dst[3].clamp(0.0, 1.0);
    let out_a = sa + da * (1.0 - sa);
    if out_a > 1e-5 {
        for c in 0..3 {
            dst[c] = (src[c].clamp(0.0, 1.0) * sa + dst[c].clamp(0.0, 1.0) * da * (1.0 - sa))
                / out_a;
        }
        dst[3] = out_a;
    }
}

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
    /// Further TRDT/NAM1 pairs in this INFO. Script hooks run once for the whole INFO.
    pub remaining_responses: VecDeque<(u8, String)>,
    pub duration_secs: f32,
    pub elapsed_secs: f32,
    /// `INFO` Begin scripts executed when the line starts speaking.
    pub begin_scripts: Vec<CompiledScript>,
    /// `INFO` End scripts executed when the line finishes speaking (e.g. `VCG01Intro` stage advances!).
    pub end_scripts: Vec<CompiledScript>,
    pub is_say_once: bool,
    pub linked_topics: Vec<u32>,
    pub started: bool,
}

fn subtitle_duration(text: &str) -> f32 {
    (text.chars().count() as f32 * 0.055).clamp(1.8, 4.8)
}

impl ActiveSceneLine {
    fn speech_event(&self) -> SceneSpeechStartEvent {
        SceneSpeechStartEvent {
            speaker_ref_id: self.speaker_ref_id,
            speaker_name: self.speaker_name.clone(),
            target_ref_id: self.target_ref_id,
            topic_id: self.topic_id,
            info_form_id: self.info_form_id,
            response_num: self.response_num,
            quest_edid: self.quest_edid.clone(),
            voice_type: self.voice_type.clone(),
            text: self.text.clone(),
            duration_secs: self.duration_secs,
        }
    }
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

/// Resolve a 3D world position for an emitter reference ID (actor, door, activator, container,
/// marker, player, or persistent ESM position) used by `PlaySound3D`.
fn resolve_ref_world_pos(
    ref_id: u32,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    esm: &EsmIndex,
    player_pos: Vec3,
) -> Option<[f32; 3]> {
    if ref_id == 0x14 {
        return Some([player_pos.x, player_pos.y, player_pos.z]);
    }
    for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
        if a.form_id == ref_id {
            return Some([rt.pos.x, rt.pos.y, rt.pos.z + (a.local_height * 0.5).max(40.0)]);
        }
    }
    if let Some(d) = scene.doors.iter().find(|d| d.form_id == ref_id) {
        let c = d.aabb.center();
        return Some([c.x, c.y, c.z]);
    }
    if let Some(sd) = scene.swing_doors.iter().find(|d| d.refr_form_id == ref_id) {
        let c = sd.aabb.center();
        return Some([c.x, c.y, c.z]);
    }
    if let Some(ac) = scene.activators.iter().find(|a| a.form_id == ref_id) {
        let c = ac.aabb.center();
        return Some([c.x, c.y, c.z]);
    }
    if let Some(c) = scene.containers.iter().find(|c| c.form_id == ref_id) {
        let p = c.aabb.center();
        return Some([p.x, p.y, p.z]);
    }
    if let Some(m) = scene.markers.iter().find(|m| m.form_id == ref_id) {
        return Some([m.pos.x, m.pos.y, m.pos.z]);
    }
    if let Some(em) = scene.sound_emitters.iter().find(|e| e.refr_form_id == ref_id) {
        return Some(em.pos);
    }
    esm.persistent_positions.get(&ref_id).copied()
}

/// Retain the selected form across output merges. Only authored player
/// activations carry a camera sample. Scripted NPC idles use the body rig.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdlePlayback {
    pub actor_ref: u32,
    pub idle_id: u32,
    pub player_first_person: Option<bool>,
}

impl IdlePlayback {
    /// The first-person hands rig samples its action overlay, while a world
    /// actor can also play a full-body one-shot on its locomotion layer.
    pub fn play(&self, esm: &EsmIndex, lib: &mut crate::actors::AnimLibrary,
        vfs: &openbryo_formats::bsa::Vfs, state: &mut crate::actors::ActorAnimState,
        player_first_person: Option<bool>) -> bool {
        if self.player_first_person != player_first_person
            || (self.actor_ref == PLAYER_REF_ID) != player_first_person.is_some() {
            return false;
        }
        let Some(idle) = esm.idles.get(&self.idle_id) else { return false };
        let Some(key) = idle.kf_path.as_deref().and_then(|p| lib.ensure_key(p, vfs)) else { return false };
        if player_first_person == Some(true) || idle.anim_flags & 0x08 != 0 {
            state.trigger_upper(&key, false);
        } else {
            state.trigger_idle(&key, idle.loop_max.max(idle.loop_min).max(1));
        }
        true
    }
}

/// Aggregated events emitted by one `ScriptDirector` tick or event dispatch.
#[derive(Clone, Debug, Default)]
pub struct DirectorTickOutput {
    /// Result of the direct OnActivate call only. Nested triggers do not decide
    /// whether the caller should perform this object's normal interaction.
    pub activation_consumed: bool,
    pub speech_starts: Vec<SceneSpeechStartEvent>,
    pub reputation_banners: Vec<ReputationBannerEvent>,
    pub queued_messages: Vec<u32>,
    pub terminal_back_steps: usize,
    pub chargen_hooks: Vec<CharGenHookRequest>,
    pub play_binks: Vec<PlayBinkRequest>,
    pub music_changes: Vec<String>,
    pub recipe_menus: Vec<u32>,
    pub force_greet_refs: Vec<u32>,
    pub swap_textures: Vec<SwapTextureEvent>,
    pub play_idles: Vec<IdlePlayback>,
    pub player_moved_to: Option<Vec3>,
    /// A MoveTo destination's heading is in the destination scene, not the
    /// global position index. Retain its identity across a cell load.
    pub player_move_target: Option<u32>,
    /// Cross-cell or cross-worldspace player teleport issued by `MoveTo` / `MoveToMarkerWithFade`
    /// / `PositionCell` / `PositionWorld`.
    pub player_teleport: Option<(DoorCellTarget, Vec3, Option<f32>, bool)>,
    pub portal_transitions: Vec<PortalTransitionEvent>,
    pub open_teammate_container: Option<u32>,
    pub open_caravan_menu: Option<(u32, i32, f32)>,
    pub open_casino_menu: Option<(u32, u8)>,
    pub open_repair_menu: bool,
    pub open_barber_menu: bool,
    pub open_plastic_surgeon_menu: bool,
    pub warning_messages: Vec<String>,
    pub request_exit_game: bool,
    pub set_vats_target: Option<u32>,
    pub weapon_fires: Vec<ScriptWeaponFire>,
    pub detonate_explosives: Vec<u32>,
    pub request_autosave: bool,
    pub pipboy_radio_cmd: Option<PipBoyRadioCommand>,
    pub detection_events: Vec<DetectionNoiseEvent>,
    pub player_force_sneak: Option<bool>,
    pub toasts: Vec<String>,
    pub sounds: Vec<SoundPlayRequest>,
    pub blocks_executed: usize,
    pub triggers_fired: usize,
    pub unknown_opcodes: Vec<u16>,
    /// Milestone M12: `SetOpenState` requests `(door_ref, open)` for the app to animate.
    pub open_state_changes: Vec<(u32, bool)>,
    /// Milestone M12: `PlaceAtMe` / `PlaceLeveledActorAtMe` refs to instantiate in the scene.
    pub spawn_requests: Vec<crate::script::SpawnRequest>,
    /// Milestone M12: deaths dispatched to `OnDeath` this tick.
    pub deaths: Vec<crate::combat::ActorDeathEvent>,
}

impl DirectorTickOutput {
    pub fn marker_yaw_deg(&self, destination: &Scene) -> Option<f32> {
        let id = self.player_move_target?;
        let marker = destination.markers.iter().find(|m| m.form_id == id)?;
        let yaw = marker.rot_z.to_degrees();
        yaw.is_finite().then(|| yaw.rem_euclid(360.0))
    }

    /// A MoveTo can trigger more movement or spawns on arrival. Defer those
    /// operations until the next world frame, but deliver speech and music now
    /// so the first decoded response can determine the SayToDone timer.
    pub fn merge_cell_entry(&mut self, mut entry: Self) -> Option<Box<Self>> {
        let pending = (entry.player_teleport.is_some() || entry.player_moved_to.is_some()
            || !entry.spawn_requests.is_empty() || !entry.open_state_changes.is_empty()).then(|| {
            Box::new(Self {
                player_move_target: entry.player_move_target.take(),
                player_teleport: entry.player_teleport.take(),
                player_moved_to: entry.player_moved_to.take(),
                spawn_requests: std::mem::take(&mut entry.spawn_requests),
                open_state_changes: std::mem::take(&mut entry.open_state_changes),
                ..Default::default()
            })
        });
        self.merge(entry);
        pending
    }

    pub fn merge(&mut self, other: DirectorTickOutput) {
        self.speech_starts.extend(other.speech_starts);
        self.reputation_banners.extend(other.reputation_banners);
        self.queued_messages.extend(other.queued_messages);
        self.terminal_back_steps += other.terminal_back_steps;
        self.chargen_hooks.extend(other.chargen_hooks);
        self.play_binks.extend(other.play_binks);
        self.music_changes.extend(other.music_changes);
        self.recipe_menus.extend(other.recipe_menus);
        self.force_greet_refs.extend(other.force_greet_refs);
        self.swap_textures.extend(other.swap_textures);
        self.play_idles.extend(other.play_idles);
        if other.player_moved_to.is_some() || other.player_teleport.is_some() {
            self.player_moved_to = other.player_moved_to;
            self.player_teleport = other.player_teleport;
            self.player_move_target = other.player_move_target;
        }
        self.portal_transitions.extend(other.portal_transitions);
        if other.open_teammate_container.is_some() {
            self.open_teammate_container = other.open_teammate_container;
        }
        if other.open_caravan_menu.is_some() {
            self.open_caravan_menu = other.open_caravan_menu;
        }
        if other.open_casino_menu.is_some() {
            self.open_casino_menu = other.open_casino_menu;
        }
        self.open_repair_menu |= other.open_repair_menu;
        self.open_barber_menu |= other.open_barber_menu;
        self.open_plastic_surgeon_menu |= other.open_plastic_surgeon_menu;
        self.warning_messages.extend(other.warning_messages);
        self.request_exit_game |= other.request_exit_game;
        if other.set_vats_target.is_some() {
            self.set_vats_target = other.set_vats_target;
        }
        self.weapon_fires.extend(other.weapon_fires);
        self.detonate_explosives.extend(other.detonate_explosives);
        self.request_autosave |= other.request_autosave;
        if other.pipboy_radio_cmd.is_some() {
            self.pipboy_radio_cmd = other.pipboy_radio_cmd;
        }
        self.detection_events.extend(other.detection_events);
        if other.player_force_sneak.is_some() {
            self.player_force_sneak = other.player_force_sneak;
        }
        self.toasts.extend(other.toasts);
        self.sounds.extend(other.sounds);
        self.blocks_executed += other.blocks_executed;
        self.triggers_fired += other.triggers_fired;
        self.unknown_opcodes.extend(other.unknown_opcodes);
        self.open_state_changes.extend(other.open_state_changes);
        self.spawn_requests.extend(other.spawn_requests);
        self.deaths.extend(other.deaths);
    }
}

/// Live event-driven `SCDA` Script Director managing active `QUST` `GameMode` scripts,
/// cell-object `GameMode` scripts, `XPRM` `TriggerVolume` enter/inside/leave transitions,
/// `OnActivate`/`OnDeath`/`OnHit`/`MenuMode` dispatch, `MESG`/`GetButtonPressed` queues,
/// `IMAD` screen modifiers, 7-flag `PlayerControlFlags`, and multi-NPC `Say`/`SayTo` scenes.
/// New-game start location resolved from the opening quest's `player.MoveTo` marker
/// (see [`ScriptDirector::new_game_start_location`]).
#[derive(Clone, Debug, PartialEq)]
pub struct NewGameStartLocation {
    /// Interior cell EDID, or `"gx,gy"` grid for an exterior marker (parse with `CellTarget::parse`).
    pub cell_spec: String,
    /// Worldspace EDID for exterior markers; empty for interiors.
    pub world_edid: String,
    /// The persistent marker `REFR` the player is moved to.
    pub marker_ref: u32,
    /// The marker's placed position.
    pub marker_pos: Vec3,
}

/// The quest whose stage 0 opens a new game (the engine starts it alongside every
/// `Start Game Enabled` quest).
fn opening_quest(esm: &EsmIndex) -> Option<&openbryo_formats::esm::QuestRecord> {
    esm.find_quest_by_edid("VCG00")
}

pub(crate) mod destruction;
mod object_hit;
mod trespass;

#[derive(Clone, Debug, Default)]
pub struct ScriptDirector {
    tick_accum: f32,
    trespass: HashMap<u32, trespass::Warning>,
    /// A VM event may enable or move an actor that is absent from the loaded tile.
    pending_arrivals: bool,
    /// Actual gameplay camera, supplied by the renderer before ticking. Unset in headless runs.
    pub first_person: Option<bool>,
    player_running: Option<bool>,
    player_swimming: Option<bool>,
    player_anim_action: Option<u8>,
    pub raining: Option<bool>,
    planted_on: Option<HashSet<u32>>,
    /// Latest resolved VATS shot, cleared by the caller when playback ends.
    vats: Option<VatsConditionState>,
    /// Per `TriggerVolume.form_id` -> set of actor FormIDs currently inside (`PLAYER_REF_ID` + scene actors).
    trigger_inside: HashMap<u32, HashSet<u32>>,
    /// Scripted refs whose `Begin OnLoad` already ran in the current cell.
    fired_onload: HashSet<u32>,
    /// Active non-actor PlayGroup selections and their elapsed game seconds.
    pub object_groups: HashMap<u32, (u16, f32)>,
    /// XPRM owners whose OnLoad ran while this reference remained in the loaded window.
    loaded_script_triggers: HashSet<u32>,
    /// Currently playing multi-NPC `Say`/`SayTo` line.
    pub current_scene_line: Option<ActiveSceneLine>,
    /// Queued follow-up `Say`/`SayTo` scene lines.
    pub scene_queue: VecDeque<ActiveSceneLine>,
    /// Silent `Say`/`SayTo` calls with zero matching `INFO`s that still fire `Begin SayToDone`.
    silent_say_to_done: VecDeque<(u32, u32, Option<u32>, u32)>,
    /// Queued `ShowMessage` `MESG` FormIDs waiting for UI modal/toast presentation.
    pub pending_mesg_queue: VecDeque<(u32, Option<u32>)>,
    /// Placed reference or quest that issued the active MESG. Multiple
    /// references can share a script and poll GetButtonPressed every tick.
    message_source: Option<u32>,
    /// Player portal action requested by a script, identified by both ends of the link.
    pending_player_door: Option<(u32, u32)>,
    /// A delayed script Activate can request a terminal after a modal closes.
    pub pending_terminal: Option<u32>,
    /// Device awaiting the dialogue menu, independent of the remote actor's cell.
    pub pending_talking_activator: Option<u32>,
    /// Queued character creation hooks (`GetPlayerName`, `ShowRaceMenu`, `ShowLoveTesterMenuParams`, `SetTagSkills`, `ShowTraitMenu`).
    pub pending_chargen_hooks: VecDeque<CharGenHookRequest>,
    /// Queued `PlayBink` video requests.
    pub pending_binks: VecDeque<PlayBinkRequest>,
    /// Queued `ShowRecipeMenu` crafting list FormIDs.
    pub pending_recipe_menus: VecDeque<u32>,
    /// Queued ForceGreet actor FormIDs (`StartConversation Player` / `PACK_TYPE_DIALOGUE`).
    pub pending_force_greets: VecDeque<u32>,
    /// Explicit PKDD conversations and script-granted player greetings await acceptance.
    greet_packages: HashMap<u32, u32>,
    /// Explicit DIAL FormID requested by `Actor.StartConversation Player, <Topic>`.
    greet_topics: HashMap<u32, u32>,
    /// Button index clicked on the most recent `MESG` modal (consumed by `GetButtonPressed`).
    pub last_button_pressed: Option<i32>,
    /// Generic `IMAD` ImageSpace Modifier state (zero FBO cost on Mali-G31).
    pub imad_state: ImageSpaceModifierState,
    /// Authentic 7-flag player control locks driven by `DisablePlayerControls`/`EnablePlayerControls`.
    pub player_controls: PlayerControlFlags,
    /// Active BGM track requested by `PlayMusic`.
    pub current_music_track: Option<String>,
    /// Effective diffuse path for each placed reference and named NIF surface.
    pub active_swap_textures: HashMap<crate::TextureTarget, String>,
    /// Active `WRLD` FormID of the currently loaded exterior scene (`None` indoors).
    current_worldspace_id: Option<u32>,
    /// Tracks whether the previous loaded cell was an interior to implement Gamebryo's
    /// `EnableFastTravel` interior-exit reset when `keepOnCellChange == 0`.
    last_cell_was_interior: Option<bool>,
    /// Active quest FormIDs whose `QUST::SCRI` `Begin GameMode` runs at 4 Hz.
    active_quest_ids: Vec<u32>,
    /// Actors currently tracked as in-combat to detect `OnStartCombat` / `OnCombatEnd` transitions.
    in_combat_actors: HashMap<u32, (u32, Option<u32>)>,
    /// Internal recursion guard for script-triggered `Activate` / `EnterTrigger` / item lifecycle calls.
    activate_recursion_depth: u8,
    // Diagnostic telemetry
    pub total_ticks: u64,
    pub total_blocks_executed: u64,
    pub total_triggers_fired: u64,
    pub total_scenes_played: u64,
    pub unknown_opcode_count: u64,
    /// Per `Begin` block-type execution counter for diagnostics & E2E verification.
    pub block_type_counts: HashMap<u16, u64>,
}

impl ScriptDirector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_pending_arrivals(&mut self) -> bool {
        std::mem::take(&mut self.pending_arrivals)
    }

    /// Apply a script's actor transfer even when only the source reference record
    /// is loaded. Disabled actors retain their destination until explicitly enabled.
    #[allow(clippy::too_many_arguments)]
    fn move_actor(
        &mut self, id: u32, destination: (u32, String, String), pos: [f32; 3], yaw: Option<f32>,
        scene: &Scene, esm: &EsmIndex, rpg: &mut RpgState, runtimes: &mut [ActorRuntime],
        radiant: &mut RadiantAiState,
    ) {
        let (cell_id, cell_name, world_edid) = destination;
        if id == 0 || cell_id == 0 || !pos.iter().all(|x| x.is_finite())
            || yaw.is_some_and(|v| !v.is_finite()) {
            return;
        }
        let index = scene.actors.iter().position(|a| a.form_id == id);
        let live = index.and_then(|i| runtimes.get(i).map(|rt| (&scene.actors[i], rt)));
        let old = rpg.world_actors.get(id);
        let meta = esm.persistent_actors.get(&id);
        let (base_id, is_creature, edid) = if let Some((a, _)) = live {
            (a.base_id, a.is_creature, a.edid.clone())
        } else if let Some(p) = old {
            (p.base_id, p.is_creature, p.edid.clone())
        } else if let Some(m) = meta {
            (m.base_id, m.is_creature, m.edid.clone())
        } else {
            return;
        };
        let yaw_rad = yaw.or_else(|| live.map(|(_, rt)| rt.yaw_rad))
            .or_else(|| old.map(|p| p.yaw_rad)).or_else(|| meta.map(|m| m.home_rot_z)).unwrap_or(0.0);
        let is_dead = rpg.dead_actors.contains(&id) || old.is_some_and(|p| p.is_dead)
            || live.is_some_and(|(_, rt)| rt.state == ActorAiState::Dead);
        let placement = ActorWorldPlacement {
            actor_ref_id: id, base_id, is_creature, edid, cell_id, cell_name, world_edid, pos, yaw_rad,
            active_pack_id: crate::radiant::script_package(rpg, id).or_else(|| old.and_then(|p| p.active_pack_id)),
            is_following_player: rpg.follows_player(id) || live.is_some_and(|(_, rt)| rt.following_player),
            is_dead, hp: if is_dead { 0.0 } else {
                live.map(|(_, rt)| rt.hp).or_else(|| old.map(|p| p.hp)).unwrap_or(0.0)
            },
        };
        let here = crate::portal::WorldActorRegistry::placement_matches_scene(&placement, scene, esm);
        rpg.world_actors.record(placement);
        if let Some(i) = index {
            let Some(rt) = runtimes.get_mut(i) else { return };
            if !here {
                rt.state = ActorAiState::Inactive;
                rt.hostile = false;
                return;
            }
            rt.pos = Vec3::from_array(pos);
            rt.invalidate_observation();
            rt.yaw_rad = yaw_rad;
            rt.update_aabb_public(&scene.actors[i]);
            if is_dead {
                rt.state = ActorAiState::Dead;
                rt.hp = 0.0;
            } else if rt.state == ActorAiState::Inactive && rpg.is_ref_enabled(esm, id) {
                rt.state = ActorAiState::Idle;
            }
            radiant.on_actor_moved(i);
            radiant.evaluate_package_now(i);
        } else if here {
            self.pending_arrivals = true;
        }
    }

    /// True if any player control flag is currently locked.
    pub fn controls_disabled(&self) -> bool {
        self.player_controls.any_disabled()
    }

    /// Sample the active `IMAD` ImageSpace Modifier stack for the current frame.
    pub fn sample_imad(&self, esm: &EsmIndex) -> ImadComposite {
        self.imad_state.composite(esm)
    }

    /// Update the baseline worldspace `INAM` ImageSpace (preserves explicit script `SetImageSpace` overrides).
    pub fn set_world_image_space(&mut self, imgs_id: Option<u32>) {
        self.imad_state.set_world_image_space(imgs_id);
    }

    /// Currently active exterior `WRLD` FormID (updated on `on_enter_cell`), or `None` indoors.
    #[inline]
    pub fn current_worldspace_id(&self) -> Option<u32> {
        self.current_worldspace_id
    }

    /// Feed the clicked button index from a `MESG` modal back to `GetButtonPressed`.
    /// Immediately primes `tick_accum` so the very next `GameMode` tick executes and lets the
    /// calling script read `button_idx` before any back-to-back modal can overwrite it.
    pub fn notify_mesg_button(&mut self, button_idx: i32) {
        self.last_button_pressed = Some(button_idx);
        self.tick_accum = self.tick_accum.max(0.25);
    }

    /// True while a `MessageBox` button press has not yet been consumed by a script tick.
    pub fn has_unconsumed_button_press(&self) -> bool {
        self.last_button_pressed.is_some()
    }

    /// Extend the currently playing `Say`/`SayTo` scene line duration to at least `min_secs`
    /// so decoded voice audio (especially with shorter CJK subtitles) is not cut off early by the
    /// next queued line. Returns the effective duration for syncing subtitle display.
    pub fn extend_current_speech_duration(
        &mut self,
        info_form_id: u32,
        response_num: u8,
        min_secs: f32,
    ) -> f32 {
        let clamped = min_secs.clamp(0.0, 25.0);
        if let Some(line) = self.current_scene_line.as_mut() {
            if line.info_form_id == info_form_id && line.response_num == response_num {
                if clamped > line.duration_secs {
                    line.duration_secs = clamped;
                }
                return line.duration_secs;
            }
        }
        clamped
    }

    /// A decoded recording replaces the text-length estimate. Start timing at dispatch,
    /// since the director may have already consumed part of the first simulation tick.
    pub fn sync_speech_audio(&mut self, info_id: u32, response: u8, duration: f32) {
        if let Some(line) = &mut self.current_scene_line {
            if line.info_form_id == info_id
                && line.response_num == response
                && duration.is_finite()
                && duration > 0.0
            {
                line.duration_secs = line.elapsed_secs + duration;
            }
        }
    }

    /// Pop the next `ShowMessage` `MESG` FormID queued by an `SCDA` script.
    pub fn pop_pending_mesg(&mut self) -> Option<u32> {
        if self.has_unconsumed_button_press() {
            return None;
        }
        let (message, source) = self.pending_mesg_queue.pop_front()?;
        self.message_source = source;
        Some(message)
    }

    /// Pop the next character creation script hook (`GetPlayerName`, `ShowRaceMenu`, `ShowLoveTesterMenuParams`, `SetTagSkills`, `ShowTraitMenu`).
    pub fn pop_chargen_hook(&mut self) -> Option<CharGenHookRequest> {
        self.pending_chargen_hooks.pop_front()
    }

    /// Pop the next `PlayBink` video request emitted by `SCDA`.
    pub fn pop_bink_request(&mut self) -> Option<PlayBinkRequest> {
        self.pending_binks.pop_front()
    }

    /// Pop the next `ShowRecipeMenu` crafting request emitted by `SCDA`.
    pub fn pop_recipe_menu(&mut self) -> Option<u32> {
        self.pending_recipe_menus.pop_front()
    }

    /// Pop the next ForceGreet actor FormID emitted by `StartConversation Player` or `PACK_TYPE_DIALOGUE`.
    pub fn pop_force_greet(&mut self) -> Option<u32> {
        let id = self.pending_force_greets.pop_front()?;
        self.greet_packages.remove(&id);
        self.greet_topics.remove(&id);
        Some(id)
    }

    /// Resolve a queued package only when its menu can open. Schedule, range
    /// and INFO conditions can all change while another prompt is on screen.
    #[allow(clippy::too_many_arguments)]
    pub fn take_force_greet_dialogue(
        &mut self, scene: &Scene, esm: &EsmIndex, rpg: &mut RpgState,
        radiant: &mut RadiantAiState, runtimes: &mut [ActorRuntime], player_pos: Vec3, hour: f32,
    ) -> Option<(usize, DialogueSession, DirectorTickOutput)> {
        let id = *self.pending_force_greets.front()?;
        let requested = self.greet_packages.get(&id).copied();
        let requested_topic = self.greet_topics.get(&id).copied();
        self.pop_force_greet();
        let idx = scene.actors.iter().position(|a| a.form_id == id)?;
        let actor = &scene.actors[idx];
        let rt = runtimes.get(idx)?;
        if rt.form_id != id || !rt.is_alive_active() || rt.hostile || !rpg.is_ref_enabled(esm, id) { return None; }
        let (session, rep) = if let Some(pack_id) = requested {
            let pack = radiant.select_active_package(idx, hour, actor, scene, esm, rpg)?;
            if pack.form_id != pack_id || rt.unconscious_timer > 0.0 { return None; }
            let target = pack.target.filter(|t| t.target_type == 0 && t.target_id == PLAYER_REF_ID)?;
            let data = esm.package_dialogues.get(&pack_id).filter(|d| !d.say_to)?;
            let topic = crate::radiant::specific_topic(esm, data.topic);
            let delta = player_pos.sub(rt.pos);
            let area = crate::radiant::player_dialogue_area(pack, scene, esm, rpg, player_pos);
            if area == Some(false) { return None; }
            let (distance, range) = if topic.is_some() || area.is_some() {
                if !radiant.at_dialogue_location(pack, rt.pos, scene, esm, rpg, runtimes) { return None; }
                (
                    delta.length(),
                    crate::radiant::dialogue_range_for_package(
                        pack,
                        target.count_or_dist,
                        rt.pos,
                        player_pos,
                        scene,
                        esm,
                        rpg,
                    ),
                )
            } else {
                if !radiant.is_override(idx, id, pack_id, rpg) { return None; }
                (delta.x.hypot(delta.y), crate::radiant::greeting_range(target.count_or_dist))
            };
            if !distance.is_finite() || distance > range { return None; }
            let session = DialogueSession::package_topic(esm, rpg, actor, scene.cell_form_id, topic)?;
            if !radiant.accept_package_dialogue(idx, id, pack_id, rpg) { return None; }
            session.begin_greeting(esm, rpg, hour)
        } else if let Some(topic_id) = requested_topic {
            let session = DialogueSession::package_topic(esm, rpg, actor, scene.cell_form_id, Some(topic_id))?;
            session.begin_greeting(esm, rpg, hour)
        } else {
            DialogueSession::start_interactive(esm, rpg, id, actor.base_id, &actor.name, actor.race_id,
                actor.is_creature, scene.cell_form_id, hour)
        };
        let mut out = self.ingest_external_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour);
        if let Some(pack_id) = requested {
            out.merge(self.on_package_lifecycle(id, actor.base_id, pack_id, PackageLifecycleKind::Done,
                scene, esm, rpg, radiant, runtimes, player_pos, hour));
        }
        Some((idx, session, out))
    }

    /// True if any modal script prompt (message box `DNAM & 0x01` or CharGen hook) is queued.
    pub fn has_pending_modal_prompt(&self) -> bool {
        !self.pending_mesg_queue.is_empty() || !self.pending_chargen_hooks.is_empty()
    }

    /// True if a blocking `MESG` (`DNAM & 0x01`) or CharGen hook is queued (excludes corner toasts).
    pub fn has_blocking_modal_prompt(&self, esm: &EsmIndex) -> bool {
        !self.pending_chargen_hooks.is_empty()
            || self.pending_mesg_queue.iter().any(|(mid, _)| {
                esm.messages
                    .get(mid)
                    .map(|m| m.is_message_box())
                    .unwrap_or(true)
            })
    }

    /// Boot a fresh New Game strictly via real `FalloutNV.esm` quests:
    /// 1. Starts every `Start Game Enabled` (`QUST::DATA & 0x01`) quest in `esm` (`VCG01`, `VCG01Test`,
    ///    `VFreeformGoodsprings`, etc.).
    /// 2. Starts `VCG00` and executes `VCG00` Stage 0 compiled `SCDA` bytecode (`imod WhiteISFX`,
    ///    `player.moveto VCG01PlayerStartMarkerREF`, `playmusic`, `PlayBink`, `SetStage VCG00 90`)!
    #[allow(clippy::too_many_arguments)]
    /// Where a new game begins, derived purely from `FalloutNV.esm`: the persistent marker that the
    /// opening quest's stage-0 result script sends the player to (`player.MoveTo <marker>`), resolved
    /// to its owning cell. The scripts run in a throwaway VM/`RpgState`, so nothing is mutated.
    pub fn new_game_start_location(esm: &EsmIndex) -> Option<NewGameStartLocation> {
        let quest = opening_quest(esm)?;
        let mut scratch = RpgState::new_game(esm);
        let rep = crate::script::run_quest_stage(esm, &mut scratch, quest.form_id, 0);
        for (actor_ref, dest_ref) in rep.moved_refs {
            if actor_ref != PLAYER_REF_ID {
                continue;
            }
            let (Some(&owner), Some(&pos)) =
                (esm.door_owners.get(&dest_ref), esm.persistent_positions.get(&dest_ref))
            else {
                continue;
            };
            let (_cid, cname, wedid) = describe_owner_at_pos(esm, owner, pos);
            if cname.is_empty() {
                continue;
            }
            let cell_spec = if wedid.is_empty() {
                cname
            } else {
                let gx = (pos[0] / crate::terrain::CELL_SIZE).floor() as i32;
                let gy = (pos[1] / crate::terrain::CELL_SIZE).floor() as i32;
                format!("{gx},{gy}")
            };
            return Some(NewGameStartLocation {
                cell_spec,
                world_edid: wedid,
                marker_ref: dest_ref,
                marker_pos: Vec3::from_array(pos),
            });
        }
        None
    }

    pub fn start_new_game(
        &mut self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();

        // 1. Register every `Start Game Enabled` quest from `FalloutNV.esm` generically.
        for qrec in esm.start_game_enabled_quests() {
            if !rpg.quests.iter().any(|q| q.quest_id == qrec.form_id) {
                let title = if !qrec.full_name.is_empty() {
                    qrec.full_name.clone()
                } else {
                    qrec.edid.clone()
                };
                rpg.quests.push(crate::rpg::QuestProgress {
                    quest_id: qrec.form_id,
                    edid: qrec.edid.clone(),
                    title,
                    stage: 0,
                    completed: false,
                    objective: String::new(),
                });
            }
        }

        // 2. Start `VCG00` and execute Stage 0 real `SCDA` result scripts!
        if let Some(vcg00) = opening_quest(esm) {
            let qid = vcg00.form_id;
            if !rpg.quests.iter().any(|q| q.quest_id == qid) {
                rpg.quests.push(crate::rpg::QuestProgress {
                    quest_id: qid,
                    edid: vcg00.edid.clone(),
                    title: if !vcg00.full_name.is_empty() {
                        vcg00.full_name.clone()
                    } else {
                        vcg00.edid.clone()
                    },
                    stage: 0,
                    completed: false,
                    objective: String::new(),
                });
            }
            if vcg00.stages.iter().any(|s| s.index == 0) {
                let ctx = self.build_context(
                    qid,
                    qid,
                    qid,
                    player_pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    0.0,
                    None,
                    None,
                    None,
                    PLAYER_REF_ID,
                    None,
                );
                let mut rep = crate::script::ScriptExecReport::default();
                crate::script::apply_quest_stage(esm, rpg, &ctx, &mut rep, qid, 0);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
            }
        }

        self.refresh_active_quests(esm, rpg);
        out
    }

    /// Both XTEL portals and moving leaves can own scripts. Use the source
    /// placement's NAME instead of a localized name or the arrival door.
    fn extend_door_scripts(
        targets: &mut Vec<(u32, u32, u32, [f32; 3])>,
        scene: &Scene, esm: &EsmIndex, rpg: &RpgState, event: u16,
    ) {
        let portals = scene.doors.iter().filter_map(|d| {
            Some((d.form_id, *esm.door_bases.get(&d.form_id)?, d.pos))
        });
        let leaves = scene.swing_doors.iter().map(|d| (d.refr_form_id, d.base_id, d.pos));
        for (id, base, pos) in portals.chain(leaves) {
            let Some(object) = esm.base_objects.get(&base) else { continue };
            let Some(sid) = object.script_id else { continue };
            let Some(script) = esm.scripts.get(&sid) else { continue };
            if &object.sig == b"DOOR" && !rpg.destroyed_refs.contains(&id)
                && rpg.is_ref_enabled(esm, id)
                && crate::script::has_event_block(&script.bytecode, event)
                && !targets.iter().any(|t| t.0 == id)
            {
                targets.push((id, base, sid, pos.to_array()));
            }
        }
    }

    /// Dispatch `Begin MenuMode <menu_id>` across active quest scripts and enabled scene object/actor
    /// scripts containing a `BLOCK_MENU_MODE` block (deduplicated by owner, with real `dt`).
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_menu_mode(
        &mut self,
        menu_id: u32,
        dt: f32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        if rpg.world_snapshot.condition_frame().is_some() {
            std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut().active_menu =
                Some(menu_id);
        }
        self.refresh_active_quests(esm, rpg);
        let dt_clamped = dt.max(0.0);
        let mut seen_owners: HashSet<u32> = HashSet::new();
        let qids = self.active_quest_ids.clone();
        for qid in qids {
            if !seen_owners.insert(qid) {
                continue;
            }
            let Some(sc) = esm
                .quests
                .get(&qid)
                .and_then(|q| q.script_id)
                .and_then(|sid| esm.scripts.get(&sid))
            else {
                continue;
            };
            if !inspect_scda_blocks(&sc.bytecode).contains(&BLOCK_MENU_MODE) {
                continue;
            }
            let ctx = self.build_context(
                qid,
                qid,
                qid,
                player_pos.to_array(),
                player_pos,
                scene,
                runtimes,
                hour,
                dt_clamped,
                Some(BLOCK_MENU_MODE),
                Some(menu_id),
                None,
                PLAYER_REF_ID,
                Some(menu_id),
            );
            let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
            self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }

        let mut ref_scripts: Vec<(u32, u32, u32, [f32; 3])> = Vec::new();
        let mut push_ref = |ref_id: u32, base_id: u32, sid: u32, pos: [f32; 3]| {
            if seen_owners.insert(ref_id) {
                if let Some(sc) = esm.scripts.get(&sid) {
                    if inspect_scda_blocks(&sc.bytecode).contains(&BLOCK_MENU_MODE) {
                        ref_scripts.push((ref_id, base_id, sid, pos));
                    }
                }
            }
        };
        for tv in &scene.triggers {
            if rpg.is_ref_enabled(esm, tv.form_id) && tv.script_id != 0 {
                push_ref(tv.form_id, tv.base_id, tv.script_id, tv.pos.to_array());
            }
        }
        for act in &scene.activators {
            if rpg.is_ref_enabled(esm, act.form_id) {
                if let Some(sid) = esm.resolve_object_script(act.base_id) {
                    push_ref(act.form_id, act.base_id, sid, act.pos.to_array());
                }
            }
        }
        for t in &scene.terminals {
            if rpg.is_ref_enabled(esm, t.form_id) {
                if let Some(sid) = esm.resolve_object_script(t.base_id) {
                    push_ref(t.form_id, t.base_id, sid, t.pos.to_array());
                }
            }
        }
        for c in &scene.containers {
            if rpg.is_ref_enabled(esm, c.form_id) {
                if let Some(sid) = esm.resolve_object_script(c.base_id) {
                    push_ref(c.form_id, c.base_id, sid, c.pos.to_array());
                }
            }
        }
        for f in &scene.furniture {
            if rpg.is_ref_enabled(esm, f.form_id) {
                if let Some(sid) = esm.resolve_object_script(f.base_id) {
                    push_ref(f.form_id, f.base_id, sid, f.pos.to_array());
                }
            }
        }
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            if rpg.is_ref_enabled(esm, a.form_id) && rt.is_alive_active() {
                if let Some(sid) = esm.resolve_object_script(a.base_id) {
                    push_ref(a.form_id, a.base_id, sid, rt.pos.to_array());
                }
            }
        }
        Self::extend_door_scripts(&mut ref_scripts, scene, esm, rpg, BLOCK_MENU_MODE);
        for (ref_id, base_id, script_id, pos) in ref_scripts {
            if !rpg.is_ref_enabled(esm, ref_id) {
                continue;
            }
            let Some(sc) = esm.scripts.get(&script_id) else {
                continue;
            };
            let ctx = self.build_context(
                ref_id,
                ref_id,
                base_id,
                pos,
                player_pos,
                scene,
                runtimes,
                hour,
                dt_clamped,
                Some(BLOCK_MENU_MODE),
                Some(menu_id),
                None,
                PLAYER_REF_ID,
                Some(menu_id),
            );
            let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
            self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        out
    }

    /// Apply a `ScriptExecReport` produced externally (e.g. by interactive `DialogueSession`
    /// `INFO` Begin/End scripts) so `AddScriptPackage`, `evp`, `PlayIdle`, `Look`, `SwapTexture`,
    /// `Activate`, `DisablePlayerControls`, `ShowTraitMenu`, `PlayMusic`, and `IMAD` take effect immediately!
    #[allow(clippy::too_many_arguments)]
    pub fn ingest_external_report(
        &mut self,
        rep: ScriptExecReport,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        out
    }

    /// Process generic `RadiantTickEvents` emitted by `RadiantAiState::step`:
    /// 1. Syncs NPC furniture occupancy (`IsCurrentFurnitureRef` slot `0xFF12`),
    /// 2. Executes `PACK` `POBA`/`POEA` (`OnBegin`/`OnEnd`) compiled scripts via `ScriptVm`,
    /// 3. Queues `PACK_TYPE_DIALOGUE` ForceGreet requests onto `pending_force_greets`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_radiant_events(
        &mut self,
        events: &RadiantTickEvents,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        for &(actor_ref_id, furn_opt) in &events.furniture_updates {
            if let Some(fid) = furn_opt {
                rpg.script_locals.insert((actor_ref_id, 0xFF12), fid as f32);
            } else {
                rpg.script_locals.remove(&(actor_ref_id, 0xFF12));
            }
        }
        for &(actor_ref_id, pack_id) in &events.completed_script_packages {
            if rpg
                .script_locals
                .get(&(actor_ref_id, crate::radiant::SCRIPT_PACKAGE_SLOT))
                .is_some_and(|&v| v as u32 == pack_id)
            {
                rpg.script_locals
                    .remove(&(actor_ref_id, crate::radiant::SCRIPT_PACKAGE_SLOT));
                if let Some(pl) = rpg.world_actors.placements.get_mut(&actor_ref_id) {
                    if pl.active_pack_id == Some(pack_id) {
                        pl.active_pack_id = None;
                    }
                }
            }
        }
        for ps in &events.package_scripts {
            let pos = scene
                .actors
                .iter()
                .zip(runtimes.iter())
                .find(|(a, _)| a.form_id == ps.actor_ref_id)
                .map(|(_, rt)| rt.pos.to_array())
                .unwrap_or(player_pos.to_array());
            let ctx = self.build_context(
                ps.actor_ref_id,
                ps.actor_ref_id,
                ps.actor_base_id,
                pos,
                player_pos,
                scene,
                runtimes,
                hour,
                0.0,
                None,
                None,
                None,
                PLAYER_REF_ID,
                None,
            );
            let rep = ScriptVm::execute_compiled(&ps.script, esm, rpg, &ctx);
            self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        // 2b. Dispatch `Begin OnPackageStart` / `OnPackageDone` / `OnPackageEnd` / `OnPackageChange`
        //     on the actor's `SCRI` script!
        for pl in &events.package_lifecycle {
            let sub = self.on_package_lifecycle(
                pl.actor_ref_id,
                pl.actor_base_id,
                pl.pack_id,
                pl.kind,
                scene,
                esm,
                rpg,
                radiant,
                runtimes,
                player_pos,
                hour,
            );
            out.merge(sub);
        }
        // A patrol result's implicit Self is the patrolling actor. Keep that
        // identity through SayTo, INFO scripts and the actor's SayToDone block.
        for arrival in &events.patrol_arrivals {
            let Some(action) = esm.patrol.actions.get(&arrival.marker_ref_id) else { continue };
            let id = arrival.actor_ref_id;
            let Some(rt) = runtimes.iter().find(|rt| rt.form_id == id && rt.is_alive_active()) else { continue };
            let mut rep = ScriptExecReport::default();
            if let Some(script) = &action.script {
                let ctx = self.build_context(
                    id, id, arrival.actor_base_id, rt.pos.to_array(), player_pos, scene, runtimes,
                    hour, 0.0, None, None, None, PLAYER_REF_ID, None,
                );
                rep = ScriptVm::execute_compiled(script, esm, rpg, &ctx);
            }
            if let Some(idle) = action.idle.and_then(|idle| esm.idles.get(&idle)) {
                rep.play_idles.push((id, idle.edid.clone()));
            }
            if let Some(topic_id) = action.topic {
                rep.say_requests.push(SayRequest {
                    kind: SayKind::Say, speaker_ref_id: id, target_ref_id: None, topic_id,
                });
            }
            self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        // 2c. Persist cross-cell `XTEL` NPC portal crossings into `rpg.world_actors` & play door audio!
        for tr in &events.portal_transitions {
            rpg.world_actors.record(ActorWorldPlacement {
                actor_ref_id: tr.actor_ref_id,
                base_id: tr.actor_base_id,
                is_creature: tr.is_creature,
                edid: tr.edid.clone(),
                cell_id: tr.dest_cell_id,
                cell_name: tr.dest_cell_name.clone(),
                world_edid: tr.dest_world_edid.clone(),
                pos: tr.dest_pos.to_array(),
                yaw_rad: tr.dest_yaw_rad,
                active_pack_id: tr.active_pack_id,
                is_following_player: tr.is_following_player,
                is_dead: false,
                hp: tr.hp,
            });
            let d_player = tr.door_pos.sub(player_pos).length();
            if d_player <= 1200.0 {
                if let Some(snd) = &tr.door_sound_path {
                    out.sounds.push(SoundPlayRequest {
                        sound_id: 0,
                        filename: snd.clone(),
                        emitter_ref_id: Some(tr.door_ref_id),
                        pos: Some([tr.door_pos.x, tr.door_pos.y, tr.door_pos.z]),
                        is_3d: true,
                    });
                }
            }
            out.portal_transitions.push(tr.clone());
        }
        // 2d. Dispatch scripted `PACK_TYPE_USE_WEAPON` (type 16) shots to `OnHit` on live NPC targets.
        for shot in &events.use_weapon_hits {
            if !rpg.is_ref_enabled(esm, shot.shooter_ref_id)
                || rpg.dead_actors.contains(&shot.shooter_ref_id)
            {
                continue;
            }
            if let Some(tidx) = scene.actors.iter().position(|a| a.form_id == shot.target_ref_id) {
                if runtimes
                    .get(tidx)
                    .is_some_and(|rt| rt.is_alive_active())
                {
                    let target_base = scene.actors[tidx].base_id;
                    let sub = self.on_hit(
                        shot.target_ref_id,
                        target_base,
                        shot.shooter_ref_id,
                        None,
                        scene,
                        esm,
                        rpg,
                        radiant,
                        runtimes,
                        player_pos,
                        hour,
                    );
                    out.merge(sub);
                }
            }
        }
        // A concrete Conversation to Player opens its DIAL as an interactive
        // menu. NPC conversations and Say To use the existing scene player.
        for event in &events.dialogue_packages {
            let id = event.actor_form_id;
            let i = event.actor_idx;
            let Some(actor) = scene.actors.get(i).filter(|a| a.form_id == id) else { continue };
            let Some(rt) = runtimes.get(i).filter(|rt| rt.form_id == id && rt.is_alive_active() && !rt.hostile)
                else { continue };
            let Some(pack) = radiant.select_active_package(i, hour, actor, scene, esm, rpg)
                .filter(|p| p.form_id == event.pack_id) else { continue };
            if !rpg.is_ref_enabled(esm, id) { continue; }
            let Some(data) = esm.package_dialogues.get(&event.pack_id) else { continue };
            let Some(target) = pack.target.filter(|t| t.target_type == 0) else { continue };
            let topic = crate::radiant::specific_topic(esm, data.topic);
            let area = crate::radiant::player_dialogue_area(pack, scene, esm, rpg, player_pos);
            if !data.say_to && area == Some(false) { continue; }
            if data.say_to || topic.is_some() || area.is_some() {
                if !radiant.at_dialogue_location(pack, rt.pos, scene, esm, rpg, runtimes) { continue; }
            } else if !radiant.is_override(i, id, event.pack_id, rpg) { continue; }
            if target.target_id == PLAYER_REF_ID && !data.say_to {
                if !self.pending_force_greets.contains(&id)
                    && DialogueSession::package_topic(esm, rpg, actor, scene.cell_form_id, topic).is_some() {
                    self.pending_force_greets.push_back(id);
                    self.greet_packages.insert(id, pack.form_id);
                    out.force_greet_refs.push(id);
                }
                continue;
            }
            let Some(topic) = data.topic else { continue };
            let request = SayRequest {
                kind: if data.say_to { SayKind::SayTo } else { SayKind::StartConversation },
                speaker_ref_id: id, target_ref_id: Some(target.target_id), topic_id: topic,
            };
            if let Some(line) = resolve_scene_line(&request, scene, esm, rpg) {
                if radiant.accept_package_dialogue(i, id, pack.form_id, rpg) {
                    self.scene_queue.push_back(line);
                    out.merge(self.on_package_lifecycle(id, actor.base_id, pack.form_id, PackageLifecycleKind::Done,
                        scene, esm, rpg, radiant, runtimes, player_pos, hour));
                }
            }
        }
        for fg in &events.force_greets {
            if !self.pending_force_greets.contains(&fg.actor_form_id) {
                self.pending_force_greets.push_back(fg.actor_form_id);
            }
            out.force_greet_refs.push(fg.actor_form_id);
        }
        out
    }

    /// Dispatch `Begin OnAdd` (`0x0003`) when a scripted item is added to player/container inventory,
    /// populating `GetContainer` (`0x10CF`) with `container_ref_id`!
    #[allow(clippy::too_many_arguments)]
    pub fn on_item_add(
        &mut self,
        item_base_id: u32,
        container_ref_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        self.dispatch_item_lifecycle_block(
            BLOCK_ON_ADD,
            item_base_id,
            container_ref_id,
            None,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        )
    }

    /// Dispatch `Begin OnEquip` (`0x0004`) (and `Begin OnActorEquip` `0x001C`) when an item is equipped!
    #[allow(clippy::too_many_arguments)]
    pub fn on_item_equip(
        &mut self,
        item_base_id: u32,
        actor_ref_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        rpg.record_item_use(actor_ref_id, item_base_id, false);
        let mut out = self.dispatch_item_lifecycle_block(
            BLOCK_ON_EQUIP,
            item_base_id,
            actor_ref_id,
            None,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        );
        // Also fire `Begin OnActorEquip <item>` on the equipping actor's script if present.
        if let Some(a) = scene.actors.iter().find(|a| a.form_id == actor_ref_id) {
            if let Some(sid) = esm.resolve_object_script(a.base_id) {
                if let Some(sc) = esm.scripts.get(&sid) {
                    let pos = self
                        .find_ref_pos(actor_ref_id, scene, runtimes)
                        .unwrap_or(player_pos);
                    let mut ctx = self.build_context(
                        actor_ref_id,
                        actor_ref_id,
                        a.base_id,
                        pos.to_array(),
                        player_pos,
                        scene,
                        runtimes,
                        hour,
                        0.0,
                        Some(BLOCK_ON_ACTOR_EQUIP),
                        Some(item_base_id),
                        Some(item_base_id),
                        actor_ref_id,
                        None,
                    );
                    ctx.container_ref_id = Some(actor_ref_id);
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    if rep.blocks_entered > 0 {
                        *self.block_type_counts.entry(BLOCK_ON_ACTOR_EQUIP).or_insert(0) +=
                            rep.blocks_entered as u64;
                    }
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
                }
            }
        }
        out
    }

    /// Dispatch `Begin OnUnequip` (`0x0005`) when an item is unequipped!
    #[allow(clippy::too_many_arguments)]
    pub fn on_item_unequip(
        &mut self,
        item_base_id: u32,
        actor_ref_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        self.dispatch_item_lifecycle_block(
            BLOCK_ON_UNEQUIP,
            item_base_id,
            actor_ref_id,
            None,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        )
    }

    /// Dispatch `Begin OnDrop` (`0x0006`) when a scripted item is dropped!
    #[allow(clippy::too_many_arguments)]
    pub fn on_item_drop(
        &mut self,
        item_base_id: u32,
        dropper_ref_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        self.dispatch_item_lifecycle_block(
            BLOCK_ON_DROP,
            item_base_id,
            dropper_ref_id,
            None,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        )
    }

    /// Commit one ordinary player attack. Empty magazines and canceled attacks
    /// must not run a weapon script. A volley has only one firing event.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_player_attack(
        &mut self,
        attack: crate::combat::PlayerAttack,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> Option<DirectorTickOutput> {
        if !attack.consume(esm, rpg) {
            return None;
        }
        Some(self.on_weapon_fire(attack.weapon, PLAYER_REF_ID, scene, esm, rpg,
            radiant, runtimes, player_pos, hour))
    }

    /// V.A.T.S. and AI already commit their shots before delivering their events.
    #[allow(clippy::too_many_arguments)]
    pub fn on_weapon_fire(
        &mut self,
        weapon_id: Option<u32>,
        shooter: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let Some(id) = weapon_id.filter(|id| shooter != 0 && esm.weapons.contains_key(id)
            && crate::script::has_fire_event(esm, *id)) else {
            return DirectorTickOutput::default();
        };
        self.dispatch_item_lifecycle_block(crate::script::BLOCK_ON_FIRE, id, shooter, None,
            scene, esm, rpg, radiant, runtimes, player_pos, hour)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_item_lifecycle_block(
        &mut self,
        block_type: u16,
        item_base_id: u32,
        container_ref_id: u32,
        hit_target: Option<(u32, u32)>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        let Some(sid) = esm.resolve_object_script(item_base_id) else {
            return out;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            return out;
        };
        let pos = if container_ref_id == PLAYER_REF_ID {
            player_pos
        } else {
            self.find_ref_pos(container_ref_id, scene, runtimes)
                .unwrap_or(player_pos)
        };
        let mut ctx = self.build_context(
            item_base_id,
            item_base_id,
            item_base_id,
            pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(block_type),
            Some(hit_target.map_or(container_ref_id, |(id, _)| id)),
            hit_target.map(|(_, base)| base),
            container_ref_id,
            None,
        );
        ctx.container_ref_id = Some(container_ref_id);
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if rep.blocks_entered > 0 {
            *self.block_type_counts.entry(block_type).or_insert(0) += rep.blocks_entered as u64;
        }
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        out
    }

    /// Dispatch `Begin OnCombatEnd` (`0x000C`) on an actor's `SCRI` (and active quests) when
    /// combat finishes / hostiles are defeated or pacified!
    #[allow(clippy::too_many_arguments)]
    pub fn on_combat_end(
        &mut self,
        actor_ref_id: u32,
        actor_base_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let (opponent, base) = self.in_combat_actors.remove(&actor_ref_id).unwrap_or((0, None));
        let mut out = DirectorTickOutput::default();
        if let Some(sid) = esm.resolve_object_script(actor_base_id) {
            if let Some(sc) = esm.scripts.get(&sid) {
                let pos = self
                    .find_ref_pos(actor_ref_id, scene, runtimes)
                    .unwrap_or(player_pos);
                let ctx = self.build_context(
                    actor_ref_id,
                    actor_ref_id,
                    actor_base_id,
                    pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    0.0,
                    Some(BLOCK_ON_COMBAT_END),
                    Some(opponent),
                    base,
                    opponent,
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                if rep.blocks_entered > 0 {
                    *self.block_type_counts.entry(BLOCK_ON_COMBAT_END).or_insert(0) +=
                        rep.blocks_entered as u64;
                }
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
            }
        }
        out
    }

    /// Dispatch `Begin OnPackageStart` (`0x000F`), `OnPackageDone` (`0x0010`), `OnPackageEnd` (`0x0010`),
    /// or `OnPackageChange` (`0x0014`) on an actor's `SCRI`!
    #[allow(clippy::too_many_arguments)]
    pub fn on_package_lifecycle(
        &mut self,
        actor_ref_id: u32,
        actor_base_id: u32,
        pack_id: u32,
        kind: PackageLifecycleKind,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        // Observe the lifecycle even for actors without an attached script. A new
        // package, cancellation or restart invalidates the previous Done procedure.
        if rpg.world_snapshot.condition_frame().is_some() {
            let frame = std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut();
            if let Some(activity) = frame.actors.get_mut(&actor_ref_id) {
                activity.finished_package = (kind == PackageLifecycleKind::Done).then_some(pack_id);
            }
        }
        let Some(sid) = esm.resolve_object_script(actor_base_id) else {
            return out;
        };
        let Some(sc) = esm.scripts.get(&sid) else {
            return out;
        };
        let block_type = match kind {
            PackageLifecycleKind::Start => BLOCK_ON_PACKAGE_START,
            PackageLifecycleKind::Done => BLOCK_ON_PACKAGE_DONE,
            PackageLifecycleKind::End => BLOCK_ON_PACKAGE_END,
            PackageLifecycleKind::Change => BLOCK_ON_PACKAGE_CHANGE,
        };
        let pos = self
            .find_ref_pos(actor_ref_id, scene, runtimes)
            .unwrap_or(player_pos);
        let ctx = self.build_context(
            actor_ref_id,
            actor_ref_id,
            actor_base_id,
            pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(block_type),
            Some(pack_id),
            None,
            PLAYER_REF_ID,
            None,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if rep.blocks_entered > 0 {
            *self.block_type_counts.entry(block_type).or_insert(0) += rep.blocks_entered as u64;
        }
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        out
    }

    /// Queue any scripted `MGEF` effects attached to a `SPEL`, `ALCH`, or direct `MGEF` FormID
    /// onto `rpg.active_script_effects` so `Begin ScriptEffectStart`/`Update`/`Finish` run live!
    pub fn enqueue_script_effects_for_form(
        &mut self,
        target_ref_id: u32,
        target_base_id: u32,
        source_form_id: u32,
        esm: &EsmIndex,
        rpg: &mut RpgState,
    ) -> usize {
        let mut added = 0usize;
        if let Some(sp) = esm.spells.get(&source_form_id) {
            for ef in &sp.effects {
                if let Some(mgef) = esm.magic_effects.get(&ef.mgef_id) {
                    if let Some(sid) = mgef.script_id {
                        rpg.active_script_effects.push(ActiveScriptEffect {
                            target_ref_id,
                            target_base_id,
                            source_form_id,
                            mgef_id: ef.mgef_id,
                            script_id: sid,
                            duration_secs: ef.duration as f32,
                            elapsed_secs: 0.0,
                            started: false,
                        });
                        added += 1;
                    }
                }
            }
        } else if let Some(list) = esm.alch_effects.get(&source_form_id) {
            for ef in list {
                if let Some(mgef) = esm.magic_effects.get(&ef.mgef_id) {
                    if let Some(sid) = mgef.script_id {
                        rpg.active_script_effects.push(ActiveScriptEffect {
                            target_ref_id,
                            target_base_id,
                            source_form_id,
                            mgef_id: ef.mgef_id,
                            script_id: sid,
                            duration_secs: ef.duration as f32,
                            elapsed_secs: 0.0,
                            started: false,
                        });
                        added += 1;
                    }
                }
            }
        } else if let Some(mgef) = esm.magic_effects.get(&source_form_id) {
            if let Some(sid) = mgef.script_id {
                rpg.active_script_effects.push(ActiveScriptEffect {
                    target_ref_id,
                    target_base_id,
                    source_form_id,
                    mgef_id: mgef.form_id,
                    script_id: sid,
                    duration_secs: 1.0,
                    elapsed_secs: 0.0,
                    started: false,
                });
                added += 1;
            }
        }
        added
    }

    /// Dispatch both hit events for a shattered prop, keeping its own reference
    /// as script owner even if several props share a single script definition.
    #[allow(clippy::too_many_arguments)]
    pub fn on_target_shattered(
        &mut self,
        ref_id: u32,
        attacker_id: u32,
        weapon: Option<u32>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let base = scene.target_bottles.iter().find(|t| t.form_id == ref_id)
            .and_then(|t| t.script_base(esm));
        let Some(base_id) = base else {
            eprintln!("unresolved hit target {ref_id:08X}, rebuild the legacy data pack");
            return DirectorTickOutput::default();
        };
        // Shattering is already committed by the collision handler. A bottle
        // OnHit event carries no numerical damage to apply a second time.
        self.on_hit(ref_id, base_id, attacker_id, weapon, scene, esm,
            rpg, radiant, runtimes, player_pos, hour)
    }

    /// Apply hit damage to a destructible prop/activator/bottle and dispatch
    /// `Begin OnDestructionStageChange` (`0x0023`) whenever the destruction stage advances!
    #[allow(clippy::too_many_arguments)]
    pub fn on_destruction_damage(
        &mut self,
        ref_id: u32,
        base_id: u32,
        damage: f32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        if esm.destruction_statics.contains_key(&ref_id) && (scene.collider.is_ref_disabled(ref_id)
            || destruction::loaded_base(ref_id, scene, esm, runtimes) != Some(base_id)) {
            return DirectorTickOutput::default();
        }
        let Some(stage) = destruction::damage(esm, rpg, ref_id, base_id, damage, false) else {
            return DirectorTickOutput::default();
        };
        self.on_destruction_stage_change(ref_id, base_id, stage, scene, esm, rpg, radiant, runtimes, player_pos, hour)
    }

    /// Dispatch `Begin OnDestructionStageChange` (`0x0023`) directly on a ref's `SCRI`.
    #[allow(clippy::too_many_arguments)]
    pub fn on_destruction_stage_change(
        &mut self,
        ref_id: u32,
        base_id: u32,
        new_stage: u8,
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
        let pos = self
            .find_ref_pos(ref_id, scene, runtimes)
            .unwrap_or(player_pos);
        let mut ctx = self.build_context(
            ref_id,
            ref_id,
            base_id,
            pos.to_array(),
            player_pos,
            scene,
            runtimes,
            hour,
            0.0,
            Some(BLOCK_ON_DESTRUCTION_STAGE_CHANGE),
            Some(new_stage as u32),
            None,
            PLAYER_REF_ID,
            None,
        );
        if ctx.linked_ref_id.is_none() {
            ctx.linked_ref_id = esm.destruction_refs.get(&ref_id).and_then(|r| r.linked_ref_id);
        }
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if rep.blocks_entered > 0 {
            *self
                .block_type_counts
                .entry(BLOCK_ON_DESTRUCTION_STAGE_CHANGE)
                .or_insert(0) += rep.blocks_entered as u64;
        }
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        out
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

    fn scene_response(&self) -> Option<SpokenResponse> {
        let line = self.current_scene_line.as_ref()?;
        Some(SpokenResponse {
            speaker: line.speaker_ref_id,
            target: line.target_ref_id,
            topic: line.topic_id,
            info: line.info_form_id,
            number: line.response_num,
        })
    }

    /// Preserve script speech behind the dialogue menu, restoring it on close.
    /// Only changing the active response needs a fresh copy of a shared snapshot.
    pub fn sample_dialogue(&self, rpg: &mut RpgState, session: Option<&crate::rpg::DialogueSession>) {
        let speech = if let Some(session) = session {
            session.current_voice_line().map(|(_, topic, info, number)| SpokenResponse {
                speaker: session.speaker_ref_id,
                target: Some(PLAYER_REF_ID),
                topic,
                info,
                number,
            })
        } else {
            self.scene_response()
        };
        let proxy = session.and_then(|s| s.talking_activator_ref.map(|id| (id, s.speaker_ref_id)));
        if rpg.world_snapshot.condition_frame().and_then(|frame| frame.speech) != speech
            || rpg.world_snapshot.talking.proxy_speech != proxy
        {
            let snapshot = std::sync::Arc::make_mut(&mut rpg.world_snapshot);
            snapshot.talking.proxy_speech = proxy;
            snapshot.condition_frame_mut().speech = speech;
        }
    }

    /// Return `(speaker_name, spoken_text)` for the active multi-NPC `Say`/`SayTo` scene line.
    pub fn active_subtitle(&self) -> Option<(&str, &str)> {
        self.current_scene_line
            .as_ref()
            .map(|l| (l.speaker_name.as_str(), l.text.as_str()))
    }

    /// A small class of unparented ACTIs starts disabled and uses its own
    /// GameMode code to become available. Runtime Disable / MarkForDelete
    /// overrides are final here. OnLoad may set Destroyed until that gate opens.
    fn awaiting_self_enable(esm: &EsmIndex, rpg: &RpgState, id: u32, base: u32) -> bool {
        esm.initially_disabled_refs.contains(&id)
            && !esm.enable_parents.contains_key(&id)
            && !rpg.disabled_refs.contains(&id)
            && esm.base_objects.get(&base).is_some_and(|b| &b.sig == b"ACTI")
            && esm.resolve_object_script(base).and_then(|sid| esm.scripts.get(&sid))
                .is_some_and(|sc| sc.self_enables_in_game_mode())
    }

    /// Load the authored initial group for a controlled model before an
    /// external script changes its state. GameMode still waits for Enable.
    fn model_load_eligible(esm: &EsmIndex, rpg: &RpgState, id: u32, base: u32) -> bool {
        esm.initially_disabled_refs.contains(&id)
            && !esm.enable_parents.contains_key(&id)
            && !rpg.disabled_refs.contains(&id) && !rpg.destroyed_refs.contains(&id)
            && esm.base_objects.get(&base).is_some_and(|b| &b.sig == b"ACTI")
            && esm.resolve_object_script(base).and_then(|sid| esm.scripts.get(&sid))
                .is_some_and(|sc| sc.has_model_groups())
    }

    /// Reset per-cell trigger/load state when entering a new cell, fire `Begin OnLoad` on scripted
    /// cell refs, and run an immediate generic `XPRM` `TriggerVolume` containment check (so entry
    /// triggers like `GSJoeCobbTriggerRef` in Prospector Saloon fire naturally with zero special-casing!).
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
        // Direct loads (including save restoration) have no departure scene.
        // Portal transfers marked this already, before their first PACK query.
        rpg.begin_player_space_entry();
        if self.last_cell_was_interior == Some(true)
            && !scene.is_interior
            && !rpg.fast_travel_enabled
            && !rpg.fast_travel_persist_cell_change
        {
            rpg.fast_travel_enabled = true;
        }
        self.last_cell_was_interior = Some(scene.is_interior);
        self.player_running = None;
        self.player_swimming = None;
        self.player_anim_action = None;
        self.raining = None;
        self.planted_on = None;
        self.pending_force_greets
            .retain(|id| !self.greet_packages.contains_key(id) && !self.greet_topics.contains_key(id));
        self.greet_packages.clear();
        self.greet_topics.clear();
        self.trigger_inside.clear();
        self.fired_onload.clear();
        self.object_groups.retain(|&id, _| {
            let keep =
                scene.activators.iter().any(|a| a.form_id == id) && rpg.is_ref_enabled(esm, id);
            if !keep {
                rpg.actor_anim_groups.remove(&id);
            }
            keep
        });
        self.loaded_script_triggers.clear();
        self.pending_player_door = None;
        self.pending_talking_activator = None;
        self.in_combat_actors.clear();
        self.stop_trespass(PLAYER_REF_ID, rpg);
        self.current_scene_line = None;
        self.scene_queue.clear();
        self.silent_say_to_done.clear();
        self.sample_dialogue(rpg, None);

        // XPRM references that are not persistent are recreated when their cell
        // loads. Their SCPT locals therefore start from the authored defaults.
        // Keep locals on persistent triggers and every other reference intact.
        let transient_triggers: HashSet<u32> = scene
            .triggers
            .iter()
            .filter(|t| !esm.persistent_positions.contains_key(&t.form_id))
            .map(|t| t.form_id)
            .collect();
        if !transient_triggers.is_empty() {
            rpg.script_locals
                .retain(|(owner, _), _| !transient_triggers.contains(owner));
            rpg.script_ref_locals
                .retain(|(owner, _), _| !transient_triggers.contains(owner));
        }
        self.current_worldspace_id = if scene.is_interior {
            None
        } else {
            scene
                .cell_form_id
                .and_then(|cid| esm.world_for_cell_id(cid))
                .map(|w| w.form_id)
                .or_else(|| esm.default_world().map(|w| w.form_id))
        };

        self.refresh_active_quests(esm, rpg);

        let mut out = DirectorTickOutput::default();

        // 1. Run `Begin OnLoad` once for scripted references in the loaded cell.
        let mut onload_targets: Vec<(u32, u32, u32, [f32; 3])> = Vec::new();
        for a in &scene.actors {
            if !rpg.is_ref_enabled(esm, a.form_id) || rpg.dead_actors.contains(&a.form_id) {
                continue;
            }
            if let Some(sid) = esm.resolve_object_script(a.base_id) {
                onload_targets.push((a.form_id, a.base_id, sid, a.transform.translation.to_array()));
            }
        }
        for act in &scene.activators {
            if !rpg.is_ref_enabled(esm, act.form_id)
                && !Self::awaiting_self_enable(esm, rpg, act.form_id, act.base_id)
                && !Self::model_load_eligible(esm, rpg, act.form_id, act.base_id)
            {
                continue;
            }
            if let Some(sid) = esm.resolve_object_script(act.base_id) {
                onload_targets.push((act.form_id, act.base_id, sid, act.pos.to_array()));
            }
        }
        for term in &scene.terminals {
            if rpg.is_ref_enabled(esm, term.form_id) {
                if let Some(sid) = esm.resolve_object_script(term.base_id) {
                    onload_targets.push((term.form_id, term.base_id, sid, term.pos.to_array()));
                }
            }
        }
        Self::extend_door_scripts(&mut onload_targets, scene, esm, rpg, BLOCK_ON_LOAD);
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
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
            }
        }

        // 2. Generic immediate `XPRM` Trigger Volume containment check at spawn position.
        self.step_trigger_volumes(0.0, hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 3. Immediately start any queued scene speech line so entry scenes begin seamlessly.
        self.step_scene_dialogue(0.0, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);

        out
    }

    /// Advance the live Script Director by `dt` seconds:
    /// - Advances `IMAD` image space modifier curves & screen splatter decay
    /// - Evaluates exact 3D `TriggerVolume` enter/inside/leave transitions every frame
    /// - Ticks active `QUST` AND cell-object `Begin GameMode` scripts at `4 Hz` (`0.25s`)
    /// - Advances multi-NPC `Say` / `SayTo` scenes with smooth speaker/target facing, Begin/End scripts & `TCLT` chaining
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
        rpg.game_hour = hour.rem_euclid(24.0);
        rpg.advance_rng_epoch();
        self.object_groups.retain(|&id, (group, elapsed)| {
            if !scene.activators.iter().any(|a| a.form_id == id) {
                self.fired_onload.remove(&id);
                rpg.actor_anim_groups.remove(&id);
                return false;
            }
            if rpg.is_ref_enabled(esm, id) {
                *elapsed += dt;
                // Finite (`CYCLE_CLAMP`) object animations finish once `elapsed`
                // reaches the NIF clip's duration so `IsAnimPlaying` returns 0
                // while `object_groups` keeps the mesh clamped at its final pose.
                let finished = if let Some(motion) = scene
                    .batches
                    .iter()
                    .find_map(|b| (b.material.visibility_ref == id).then_some(b.material.motion.as_deref()).flatten())
                {
                    motion.finite_duration(*group).is_some_and(|dur| *elapsed >= dur)
                } else {
                    *group != 0 && *elapsed >= 2.5
                };
                if finished {
                    rpg.actor_anim_groups.remove(&id);
                }
            }
            true
        });
        self.loaded_script_triggers.retain(|id| {
            if scene.triggers.iter().any(|tv| tv.form_id == *id) { return true; }
            self.trigger_inside.remove(id);
            false
        });
        let refresh_perception = self.tick_accum + dt >= 0.25 || !rpg.world_snapshot.loaded;
        self.advance_trespass(dt, scene, esm, rpg, runtimes);
        self.refresh_world_snapshot(scene, esm, rpg, radiant, runtimes, player_pos, refresh_perception);
        if let Some(witness) = self.trespass_witness(scene, esm, rpg, runtimes) {
            let mut alarm = ScriptExecReport::default();
            alarm.trespass_alarms.push((witness, PLAYER_REF_ID, 0));
            self.apply_report(alarm, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        let early_deaths = self.dispatch_pending_deaths(scene, esm, rpg, radiant, runtimes, player_pos, hour);
        out.merge(early_deaths);

        // 0. Step `IMAD` curves & splatter decay (zero FBO overhead!)
        self.imad_state.step(dt, esm);

        // 0a. Decay active 3D detection noise pulses & sync live actor knockdown / anim state into `rpg`
        rpg.step_noise_events(dt);
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            let ks = rt.knocked_state();
            if ks > 0 {
                rpg.actor_knocked_states.insert(a.form_id, ks);
            } else {
                rpg.actor_knocked_states.remove(&a.form_id);
            }
            if let Some(g) = rt.active_anim_group {
                rpg.actor_anim_groups.insert(a.form_id, g);
            } else if rt.anim_group_timer <= 0.0 {
                rpg.actor_anim_groups.remove(&a.form_id);
            }
        }

        self.step_destruction(dt, hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 0b. Step active timed scripted magic effects (`ScriptEffectStart`/`Update`/`Finish`)!
        self.step_script_effects(dt, hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 0c. Detect combat entry (`OnStartCombat`) & combat completion (`OnCombatEnd`) transitions!
        self.step_combat_lifecycle(hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 1. Live `XPRM` Trigger Volume containment detector (Player + active scene actors)
        self.step_trigger_volumes(dt, hour, player_pos, scene, esm, rpg, radiant, runtimes, &mut out);

        // 2. 4 Hz `Begin GameMode` tick for active quests + scripted cell refs
        self.tick_accum += dt;
        const GAME_MODE_STEP: f32 = 0.25;
        if self.tick_accum >= GAME_MODE_STEP {
            let seconds_passed = self.tick_accum;
            self.tick_accum = 0.0;
            self.total_ticks += 1;
            let btn_at_tick_start = self.last_button_pressed;
            self.refresh_active_quests(esm, rpg);

            // 2a. Tick active `QUST::SCRI` `Begin GameMode` scripts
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
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
            }

            // 2b. Tick `Begin GameMode` on scripted cell references and living actors.
            //     (Drives `VCG01DocMitchellCouchTriggerSCRIPT`, `VCG01DocMitchellChairTriggerSCRIPT`,
            //      `VCG01CasualHardcoreMessageSCRIPT`, `GSDocMitchellScript`, etc. natively!)
            let mut ref_scripts: Vec<(u32, u32, u32, [f32; 3])> = Vec::new();
            for tv in &scene.triggers {
                if rpg.is_ref_enabled(esm, tv.form_id) && tv.script_id != 0 {
                    ref_scripts.push((tv.form_id, tv.base_id, tv.script_id, tv.pos.to_array()));
                }
            }
            for act in &scene.activators {
                let (id, base, pos) = (act.form_id, act.base_id, act.pos.to_array());
                let Some(sid) = esm.resolve_object_script(base) else { continue };
                if rpg.is_ref_enabled(esm, id) || Self::awaiting_self_enable(esm, rpg, id, base) {
                    ref_scripts.push((id, base, sid, pos));
                }
            }
            for term in &scene.terminals {
                if rpg.is_ref_enabled(esm, term.form_id) {
                    if let Some(sid) = esm.resolve_object_script(term.base_id) {
                        ref_scripts.push((term.form_id, term.base_id, sid, term.pos.to_array()));
                    }
                }
            }
            for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
                if rpg.is_ref_enabled(esm, a.form_id) && rt.is_alive_active() {
                    if let Some(sid) = esm.resolve_object_script(a.base_id) {
                        ref_scripts.push((a.form_id, a.base_id, sid, rt.pos.to_array()));
                    }
                }
            }
            Self::extend_door_scripts(&mut ref_scripts, scene, esm, rpg, BLOCK_GAME_MODE);
            // A seat can start a timed script on activation. A bed may need
            // the first GameMode pass after its sleep menu has closed. Both
            // retain locals on the placement even after the player stands.
            for f in &scene.furniture {
                let Some(base) = esm.base_objects.get(&f.base_id) else { continue };
                let Some(sid) = base.script_id else { continue };
                if &base.sig == b"FURN" && rpg.is_ref_enabled(esm, f.form_id)
                    && !rpg.destroyed_refs.contains(&f.form_id)
                    && esm.scripts.get(&sid).is_some_and(|s| crate::script::has_event_block(&s.bytecode, BLOCK_GAME_MODE))
                    && !ref_scripts.iter().any(|s| s.0 == f.form_id)
                {
                    ref_scripts.push((f.form_id, f.base_id, sid, f.pos.to_array()));
                }
            }
            for (ref_id, base_id, script_id, pos) in ref_scripts {
                let Some(sc) = esm.scripts.get(&script_id) else {
                    continue;
                };
                if !rpg.is_ref_enabled(esm, ref_id)
                    && !(Self::awaiting_self_enable(esm, rpg, ref_id, base_id)
                        && scene.activators.iter().any(|a| a.form_id == ref_id))
                {
                    continue;
                }
                let ctx = self.build_context(
                    ref_id,
                    ref_id,
                    base_id,
                    pos,
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    seconds_passed,
                    Some(BLOCK_GAME_MODE),
                    None,
                    None,
                    PLAYER_REF_ID,
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
            }
            // An inventory armor script can pair OnEquip/AddSpell with a GameMode
            // GetEquipped/RemoveSpell check. Tick each granting base once, including
            // one final cleanup after the last copy leaves the player's inventory.
            for item in rpg.water_ability_armors() {
                let script = esm.resolve_object_script(item).and_then(|id| esm.scripts.get(&id));
                if let Some(sc) = script.filter(|s| inspect_scda_blocks(&s.bytecode).contains(&BLOCK_GAME_MODE)) {
                    let mut ctx = self.build_context(
                        item, item, item, player_pos.to_array(), player_pos, scene, runtimes,
                        hour, seconds_passed, Some(BLOCK_GAME_MODE), None, None, PLAYER_REF_ID, None,
                    );
                    ctx.container_ref_id = (rpg.item_count(item) > 0).then_some(PLAYER_REF_ID);
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    *self.block_type_counts.entry(BLOCK_GAME_MODE).or_default() += rep.blocks_entered as u64;
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
                }
                rpg.retire_unworn_abilities(item);
            }
            // Match GECK semantics: once every active quest and cell-ref `GameMode` script has had
            // a chance to observe `GetButtonPressed`, drop any unread button (e.g. from a 1-button
            // informational tutorial `ShowMessage`) so it cannot block future modals forever.
            if btn_at_tick_start.is_some() && self.last_button_pressed == btn_at_tick_start {
                self.last_button_pressed = None;
                self.message_source = None;
            }
            // GameMode runs at 4 Hz. Clearing on a render frame instead would
            // lose transitions between ticks or expose them to only one script.
            if rpg.world_snapshot.player_entering_space {
                std::sync::Arc::make_mut(&mut rpg.world_snapshot).player_entering_space = false;
            }
        }

        // 3. Advance active multi-NPC `Say` / `SayTo` scene lines + facing + Begin/End scripts + `SayToDone`
        self.step_scene_dialogue(dt, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);

        // 4. `OnDeath` for deaths caused by this tick's scripts (`Kill`, explosions, ...).
        let late = self.dispatch_pending_deaths(scene, esm, rpg, radiant, runtimes, player_pos, hour);
        out.merge(late);

        out
    }

    /// Milestone M12: dispatch `Begin OnDeath` for every death queued in `rpg.pending_deaths`
    /// (player shots, NPC fire, explosions, `Kill`), recording cell-respawn bookkeeping.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_pending_deaths(
        &mut self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let mut out = DirectorTickOutput::default();
        // `OnDeath` scripts may kill further actors; bound the cascade.
        for _ in 0..8 {
            if rpg.pending_deaths.is_empty() {
                break;
            }
            let deaths = std::mem::take(&mut rpg.pending_deaths);
            for ev in deaths {
                if let Some(a) = scene.actors.iter().find(|a| a.form_id == ev.victim_ref) {
                    if let Some(cell_id) = scene.cell_form_id {
                        rpg.record_actor_death_for_respawn(esm, a.form_id, a.base_id, a.is_creature, cell_id);
                    }
                    let _ = rpg.ensure_actor_loot_initialized(a);
                }
                let sub = self.on_death(
                    ev.victim_ref,
                    ev.victim_base,
                    ev.killer_ref,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
                out.deaths.push(ev);
            }
        }
        out
    }

    /// Set the action context before evaluating VATS conditions, or pass None to clear it.
    /// Use the previous limb state to distinguish actual crippling from a leg stagger.
    pub fn set_vats_shot(
        &mut self,
        rpg: &mut RpgState,
        shot: Option<&crate::gameplay::VatsShotEvent>,
        runtimes: &[ActorRuntime],
        player_pos: Vec3,
    ) {
        use crate::layer3::DismemberOutcome;
        self.vats = shot.and_then(|shot| {
            let rt = runtimes.get(shot.actor_idx)?;
            let before = rpg.world_snapshot.actors.get(&rt.form_id);
            let limb = shot.part.to_limb();
            let crippled = before.map(|s| {
                shot.hit && s.limb_conditions[limb.index()] > 0.0 && rt.limb_conditions[limb.index()] <= 0.0
            });
            let height = rt.world_aabb.max.z - rt.world_aabb.min.z;
            Some(VatsConditionState {
                target_ref: Some(rt.form_id),
                target_height: (height.is_finite() && height > 0.0).then_some(height),
                weapon: shot.weapon,
                action: shot.action,
                target_base: before.map(|s| s.base_id),
                distance: Some(rt.pos.sub(player_pos).length()),
                target_part_av: Some(u32::from(limb.actor_value())),
                success: Some(shot.hit),
                critical: Some(shot.crit),
                fatal: Some(shot.killed),
                exploded: Some(matches!(shot.dismemberment, DismemberOutcome::Exploded { .. })),
                dismembered: Some(shot.dismemberment.is_dismembered()),
                crippled,
            })
        });
        if rpg.world_snapshot.condition_frame().is_some() {
            std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut().vats = self.vats;
        }
    }

    /// Use only the player rig currently being stepped by the host.
    pub fn sample_player_animation(&mut self, anim: Option<&crate::actors::ActorAnimState>) {
        self.player_anim_action = anim.and_then(|a| a.upper_action);
    }

    /// Sample the scene's actual placed explosives. A proximity mine near an
    /// actor does not count as a reverse-pickpocketed live charge.
    pub fn sample_planted_explosives(&mut self, placed: &[crate::gameplay::PlacedExplosive]) {
        let refs = self.planted_on.get_or_insert_with(HashSet::new);
        refs.clear();
        refs.extend(placed.iter().filter(|ex| ex.armed).filter_map(|ex| ex.attached_actor_ref_id));
    }

    /// Observe displacement after collision. Input alone also moves against a wall.
    pub fn sample_player_motion(&mut self, player: &crate::physics::PlayerController, before: Vec3, dt: f32) {
        self.player_swimming = player.walk_mode.then_some(player.is_swimming);
        let delta = player.foot_pos.sub(before);
        let speed = delta.x.hypot(delta.y) / dt.clamp(0.0001, 0.05);
        self.player_running = (player.walk_mode && dt > 0.0 && dt.is_finite() && speed.is_finite()).then_some(
            player.grounded && !player.is_seated && !player.is_swimming && !player.crouching
                && speed > crate::physics::PLAYER_RUN_THRESHOLD,
        );
    }

    /// Milestone M12: rebuild `rpg.world_snapshot` from the live scene (perception refreshed
    /// when `refresh_perception`).
    #[allow(clippy::too_many_arguments)]
    pub fn refresh_world_snapshot(
        &self,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &RadiantAiState,
        runtimes: &[ActorRuntime],
        player_pos: Vec3,
        refresh_perception: bool,
    ) {
        let mut talking: Vec<u32> = Vec::new();
        if let Some(l) = &self.current_scene_line {
            talking.push(l.speaker_ref_id);
        }
        let mut snap = crate::combat::build_world_snapshot(
            scene,
            runtimes,
            radiant,
            esm,
            rpg,
            &talking,
            player_pos,
            &rpg.world_snapshot,
            refresh_perception,
            self.current_worldspace_id(),
        );
        let prev = &rpg.world_snapshot;
        let frame = snap.condition_frame_mut();
        frame.actors.reserve(runtimes.len() + 1);
        frame.first_person = self.first_person;
        frame.raining = self.raining;
        frame.vats = self.vats;
        frame.speech = self.scene_response();
        self.sample_trespass(scene, esm, rpg, frame);
        frame
            .map_markers
            .extend(rpg.visible_map_markers.iter().chain(&rpg.shown_map_markers).map(|&id| (id, 1)));
        frame.map_markers.extend(rpg.discovered_map_markers.iter().map(|&id| (id, 2)));
        frame.effects.extend(crate::script::active_condition_effects(rpg, esm));
        frame.destruction_stages.extend(rpg.destruction_stages.iter().map(|(&id, &(_, s))| (id, s)));
        frame.casino_stages.extend(esm.casinos.keys().map(|&id| (id, rpg.casino_winnings_level(esm, id))));
        frame.linked_refs.extend(scene.markers.iter().filter_map(|m| Some((m.form_id, m.linked_ref_id?))));

        let owned = scene.doors.iter().map(|d| (d.form_id, d.owner_id))
            .chain(scene.swing_doors.iter().map(|d| (d.refr_form_id, d.owner_id)))
            .chain(scene.world_items.iter().map(|i| (i.form_id, i.owner_id)))
            .chain(scene.containers.iter().map(|c| (c.form_id, c.owner_id)))
            .chain(scene.furniture.iter().map(|f| (f.form_id, f.owner_id)));
        frame.owners.extend(owned.map(|(id, owner)| {
            (id, crate::polish::resolve_effective_owner(id, owner, scene, rpg))
        }));
        frame.other_refs.extend(rpg.spawned_refs.keys().copied());
        frame.other_refs.extend(scene.markers.iter().map(|m| m.form_id));
        frame.other_refs.extend(scene.activators.iter().map(|a| a.form_id));
        frame.other_refs.extend(scene.triggers.iter().map(|t| t.form_id));
        use openbryo_formats::location::ReferenceLocation;
        frame.locations.extend(rpg.world_actors.placements.iter().map(|(&id, p)| {
            (id, ReferenceLocation::recorded(esm, p.cell_id, &p.world_edid, p.pos))
        }));
        let here = |pos: Vec3| ReferenceLocation::at(Some(esm), scene.cell_form_id,
            self.current_worldspace_id(), Some(pos.to_array()));
        frame.locations.extend(scene.activators.iter().map(|a| (a.form_id, here(a.pos))));
        frame.locations.extend(scene.terminals.iter().map(|a| (a.form_id, here(a.pos))));
        frame.locations.extend(scene.triggers.iter().map(|t| (t.form_id, here(t.pos))));

        // Keep transient animation and hit history only for references still in this scene.
        let mut sample =
            |id: u32, position: [f32; 3], furniture: Option<u32>, idle: Option<&str>, fleeing| {
                let prior = prev.condition_frame().and_then(|f| f.actors.get(&id));
                let old_pos = if id == PLAYER_REF_ID {
                    (prev.loaded
                        && prev.is_interior == scene.is_interior
                        && prev.worldspace_id == self.current_worldspace_id())
                    .then_some(prev.player_pos)
                } else {
                    prev.actors.get(&id).map(|a| a.pos)
                };
                let seat = furniture.and_then(|fid| scene.furniture.iter().find(|f| f.form_id == fid));
                // Radiant uses the first BSFurnitureMarker for the actual seat transform.
                let marker = seat.and_then(|f| f.markers.first()).map(|m| m.pos_ref_1);
                let idle = idle.or_else(|| rpg.actor_playing_idles.get(&id).map(String::as_str));
                let previous_idle = prior.and_then(|a| a.last_idle);
                let last_idle = match idle {
                    Some(edid) => previous_idle
                        .filter(|id| esm.idles.get(id).is_some_and(|i| i.edid.eq_ignore_ascii_case(edid)))
                        .or_else(|| esm.find_idle_by_edid(edid).map(|i| i.form_id)),
                    None => previous_idle,
                };
                frame.actors.insert(
                    id,
                    ActorActivity {
                        moving: old_pos.map(|old| old != position),
                        running: (id == PLAYER_REF_ID).then_some(self.player_running).flatten(),
                        swimming: (id == PLAYER_REF_ID).then_some(self.player_swimming).flatten(),
                        fleeing,
                        finished_package: prior.and_then(|a| a.finished_package),
                        furniture_ref: furniture,
                        furniture_base: seat.map(|f| f.base_id),
                        furniture_marker: marker,
                        idle_playing: idle.is_some(),
                        last_idle,
                        hit_location: prior.map_or(Some(-1), |a| a.hit_location),
                        friend_hits: prior.map_or(0, |a| a.friend_hits),
                        ..Default::default()
                    },
                );
            };
        sample(PLAYER_REF_ID, player_pos.to_array(), rpg.player_furniture_ref_id, None, false);
        for rt in runtimes {
            sample(
                rt.form_id,
                rt.pos.to_array(),
                rt.current_furniture_ref_id,
                rt.active_idle_edid.as_deref(),
                rt.flee_timer > 0.0,
            );
        }
        let exposure = |pos: Vec3, water: Option<crate::scene::WaterPlane>| {
            let water = water?;
            let depth = water.height - pos.z;
            if !depth.is_finite() || depth <= crate::physics::WATER_CONTACT_DEPTH {
                return None;
            }
            esm.waters.get(&water.water_id?)?.radiation_rate(esm)
        };
        if let Some(player) = frame.actors.get_mut(&PLAYER_REF_ID) {
            player.anim_action = match rpg.actor_anim_groups.get(&PLAYER_REF_ID) {
                Some(&g) => crate::actors::anim_action_for_group(g),
                None => self.player_anim_action,
            };
            player.planted_explosive = self.planted_on.as_ref().map(|refs| refs.contains(&PLAYER_REF_ID));
            player.radiation_rate = exposure(player_pos, scene.water_at(player_pos.x, player_pos.y));
        }
        for (actor, rt) in scene.actors.iter().zip(runtimes) {
            // An inactive slot may be retained in the previous cell after MoveTo.
            // Only a live placement supersedes the registry entry sampled above.
            if rt.state != ActorAiState::Inactive {
                if let Some(location) = frame.locations.get_mut(&actor.form_id) {
                    *location = here(rt.pos);
                }
            }
            if let Some(a) = frame.actors.get_mut(&actor.form_id) {
                let (fx, fy) = crate::radiant::actor_forward_xy(rt.yaw_rad, actor.is_creature);
                if crate::combat::is_player_side(rpg, actor.form_id) {
                    frame.player_allies.insert(actor.form_id);
                }
                // Only an actual swim clip establishes swimming in a water volume.
                // Actors do not share the player's water-depth state machine.
                if rt.is_alive_active() && rt.pos.to_array().into_iter().all(f32::is_finite) {
                    use crate::actors::ActorAnimKind;
                    let clip = (!rt.anim.base_clip_key.is_empty()).then_some(rt.anim.base_kind);
                    a.running = clip.map(|kind| kind == ActorAnimKind::Run);
                    a.anim_action = match rt.active_anim_group {
                        Some(g) => crate::actors::anim_action_for_group(g),
                        None => rt.anim.upper_action,
                    };
                    a.planted_explosive = self.planted_on.as_ref().map(|refs| refs.contains(&actor.form_id));
                    let water = scene.water_at(rt.pos.x, rt.pos.y);
                    a.radiation_rate = exposure(rt.pos, water);
                    a.swimming = match water {
                        None => Some(false),
                        Some(water) if water.height <= rt.pos.z => Some(false),
                        Some(water) if water.height.is_finite()
                            && matches!(clip, Some(ActorAnimKind::SwimIdle | ActorAnimKind::SwimForward)) => Some(true),
                        _ => None,
                    };
                }
                a.forward_xy = Some([fx, fy]);
                a.scale = Some(actor.transform.scale * rt.scale_override.clamp(0.1, 10.0));
                if rt.knocked_state() != 0 || rt.state == ActorAiState::Dead {
                    let rotation = rt.body_rotation();
                    let (forward, left) = if actor.is_creature {
                        (Vec3::Y, Vec3::X.scale(-1.0))
                    } else {
                        (Vec3::X.scale(-1.0), Vec3::Y.scale(-1.0))
                    };
                    let above = |axis| {
                        let z = rotation.mul_vec3(axis).z;
                        (z.is_finite() && z.abs() > 1e-4).then_some(z > 0.0)
                    };
                    a.facing_up = above(forward);
                    a.left_up = above(left);
                }
            }
        }
        rpg.world_snapshot = std::sync::Arc::new(snap);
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
        // Reject stale interaction pairs before they can run the wrong SCRI.
        // Trigger-only ACTIs may lack a named placement, but a water source
        // needs a live device on this scene to supply the activation event.
        let invalid_device = esm.base_objects.get(&base_id).is_some_and(|b| matches!(&b.sig, b"ACTI" | b"TACT"))
            && (!rpg.is_ref_enabled(esm, ref_id) || rpg.destroyed_refs.contains(&ref_id)
                || esm.base_objects.contains_key(&ref_id)
                || match scene.activators.iter().find(|a| a.form_id == ref_id) {
                    Some(a) => a.base_id != base_id,
                    None => matches!(esm.activation.activators.get(&base_id), Some(Some(_))),
                });
        if base_id == 0 || ref_id == 0 || invalid_device {
            Self::cancel_activator_use(rpg, activator_id, None);
            return DirectorTickOutput { activation_consumed: true, ..Default::default() };
        }
        self.dispatch_activation(ref_id, base_id, activator_id, scene, esm, rpg, radiant,
            runtimes, player_pos, hour)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_activation(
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
        self.record_activation(ref_id, base_id, activator_id, scene, esm, rpg, runtimes);
        let mut out = DirectorTickOutput::default();
        let script_id = esm.resolve_object_script(base_id);
        let Some(sc) = script_id.and_then(|id| esm.scripts.get(&id)) else {
            if script_id.is_none() {
                Self::activation_idle(ref_id, activator_id, scene, esm, rpg, runtimes, &mut out);
            } else {
                Self::cancel_activator_use(rpg, activator_id, Some(ref_id));
            }
            self.queue_talking_activator(ref_id, base_id, activator_id, esm, rpg);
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
            if activator_id == PLAYER_REF_ID {
                Some(crate::polish::PLAYER_BASE_ID)
            } else {
                scene.actors.iter().find(|a| a.form_id == activator_id).map(|a| a.base_id)
                    .or_else(|| esm.persistent_actors.get(&activator_id).map(|a| a.base_id))
            },
            activator_id,
            None,
        );
        let mut rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        // Activate on the current object requests its default behavior. Re-entering
        // the same block here would duplicate quest effects and recurse.
        let mut run_default = rep.blocks_entered == 0;
        rep.activate_requests.retain(|&(target, actor, _)| {
            run_default |= target == ref_id && actor == activator_id;
            target != ref_id
        });
        out.activation_consumed = !run_default;
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        // When an OnActivate script explicitly launches a scripted conversation
        // on the activated actor (e.g. VLegateScript's second OnActivate block
        // calling StartConversation Player VHDLegateCongratulatesYou), suppress
        // the default generic GREETING activation so take_force_greet_dialogue
        // opens the scripted topic instead.
        if out.force_greet_refs.contains(&ref_id) {
            out.activation_consumed = true;
        }
        if !out.activation_consumed && out.player_teleport.is_none() {
            Self::activation_idle(ref_id, activator_id, scene, esm, rpg, runtimes, &mut out);
            self.queue_talking_activator(ref_id, base_id, activator_id, esm, rpg);
        } else {
            Self::cancel_activator_use(rpg, activator_id, Some(ref_id));
        }
        out
    }

    fn cancel_activator_use(rpg: &mut RpgState, actor: u32, reference: Option<u32>) {
        if rpg.world_snapshot.condition_frame().and_then(|f| f.item_uses.get(&actor))
            .and_then(|event| event.activation_ref).is_some_and(|id| reference.is_none() || reference == Some(id)) {
            // The attempt remains visible to the generic used-item predicates.
            let frame = std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut();
            if let Some(event) = frame.item_uses.get_mut(&actor) { event.activation_ref = None; }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_activation(&self, reference: u32, base: u32, actor: u32, scene: &Scene, esm: &EsmIndex,
        rpg: &mut RpgState, runtimes: &[ActorRuntime]) {
        let placed = esm.activation.activators.contains_key(&base)
            && rpg.is_ref_enabled(esm, reference) && !rpg.destroyed_refs.contains(&reference)
            && scene.activators.iter().any(|a| a.form_id == reference && a.base_id == base)
            && if actor == PLAYER_REF_ID { rpg.hp > 0.0 } else {
                scene.actors.iter().zip(runtimes).any(|(a, rt)| a.form_id == actor && rt.is_alive_active())
            };
        rpg.record_use(actor, base, true, placed.then_some(reference));
        if placed {
            // A camera toggle can occur between the last snapshot and this action.
            std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut().first_person = self.first_person;
        }
    }

    fn activation_idle(reference: u32, actor: u32, scene: &Scene, esm: &EsmIndex, rpg: &RpgState,
        runtimes: &mut [ActorRuntime], out: &mut DirectorTickOutput) {
        let Some(frame) = rpg.world_snapshot.condition_frame() else { return };
        let Some(event) = frame.item_uses.get(&actor) else { return };
        // A script may have disabled the device, used another item or activated
        // a second reference. Never deliver the second action a second time.
        if event.activation_ref != Some(reference)
            || esm.is_water_object(event, &rpg.enabled_refs, &rpg.disabled_refs, &rpg.destroyed_refs) != Some(true) {
            return;
        }
        let (base, race, idx, view) = if actor == PLAYER_REF_ID {
            if rpg.hp <= 0.0 || frame.first_person.is_none() { return; }
            (crate::polish::PLAYER_BASE_ID, None, None, frame.first_person)
        } else {
            let Some(i) = scene.actors.iter().zip(runtimes.iter()).position(|(a, rt)| {
                a.form_id == actor && !a.is_creature && rt.is_alive_active()
            }) else { return };
            (scene.actors[i].base_id, scene.actors[i].race_id, Some(i), None)
        };
        let mut ctx = rpg.build_condition_context_for_actor(esm, base, race, false, scene.cell_form_id);
        ctx.speaker_ref_id = actor;
        ctx.target_ref_id = reference;
        ctx.target_base_id = event.base;
        if let Some(idle) = esm.water_activation_idle(&ctx) {
            if let Some(i) = idx { runtimes[i].active_idle_edid = Some(idle.edid.clone()); }
            out.play_idles.push(IdlePlayback { actor_ref: actor, idle_id: idle.form_id, player_first_person: view });
        }
    }

    fn queue_talking_activator(
        &mut self, device: u32, base: u32, activator: u32, esm: &EsmIndex, rpg: &RpgState,
    ) {
        if activator != PLAYER_REF_ID || !esm.talking_activators.contains_key(&base)
            || !rpg.is_ref_enabled(esm, device) || rpg.destroyed_refs.contains(&device)
        {
            return;
        }
        // Leave ordinary radio toggles alone. A device with its own dialogue
        // can also speak directly, without a SetTalkingActivatorActor binding.
        if rpg.talking_activator_actor(device).is_some() || esm.dialogue().speaker_infos.contains_key(&base) {
            self.pending_talking_activator = Some(device);
        }
    }

    /// Return the requested live portal once. A script may have changed the
    /// enabled state or the scene since it requested the native action.
    /// The caller still applies the usual lock and key checks.
    pub fn take_player_door(&mut self, scene: &Scene, esm: &EsmIndex, rpg: &RpgState) -> Option<usize> {
        let (source, destination) = self.pending_player_door.take()?;
        if !rpg.is_ref_enabled(esm, source) || rpg.destroyed_refs.contains(&source) {
            return None;
        }
        let mut doors = scene.doors.iter().enumerate().filter(|(_, d)| d.form_id == source);
        let (index, door) = doors.next()?;
        (doors.next().is_none() && door.dest_door_ref_id == destination && door.dest_target.is_some())
            .then_some(index)
    }

    /// Revalidate the physical device when the menu becomes available. The actor
    /// on the other end may be disabled or entirely outside the loaded scene.
    pub fn take_talking_activator_dialogue(
        &mut self, scene: &Scene, esm: &EsmIndex, rpg: &mut RpgState, hour: f32,
    ) -> Option<(DialogueSession, ScriptExecReport)> {
        let device = self.pending_talking_activator.take()?;
        if !rpg.is_ref_enabled(esm, device) || rpg.destroyed_refs.contains(&device) {
            return None;
        }
        let session = DialogueSession::through_activator(device, scene, esm, rpg)?;
        self.sample_dialogue(rpg, Some(&session));
        Some(session.begin_greeting(esm, rpg, hour))
    }

    /// Result scripts are top-level bytecode with their own SCRO/SCRV table, even on
    /// submenus. The calling reference and its XLKR always belong to the placed TERM.
    #[allow(clippy::too_many_arguments)]
    pub fn activate_terminal_entry(
        &mut self,
        session: &mut TerminalHackSession,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> Option<DirectorTickOutput> {
        let term = scene.terminals.iter().find(|t| t.form_id == session.terminal_ref_id
            && t.base_id == session.terminal_base_id)?;
        if !rpg.is_ref_enabled(esm, term.form_id) || rpg.destroyed_refs.contains(&term.form_id) {
            return None;
        }
        let item = session.selected_item(esm, rpg, scene.cell_form_id)?;
        let mut out = DirectorTickOutput::default();
        if !item.result_script.is_empty() {
            let ctx = self.build_context(
                term.form_id, term.form_id, term.base_id, term.pos.to_array(), player_pos,
                scene, runtimes, hour, 0.0, None, None, None, PLAYER_REF_ID, Some(1057),
            );
            // An entry's local ref (commonly slot 1 for GetLinkedRef) may shadow a
            // persistent short or ref with the same number in the object's SCRI.
            let mut shadowed = Vec::new();
            for &raw in &item.result_refs {
                if raw & 0xffff_0000 == openbryo_formats::esm::SCRV_REF_TAG {
                    let key = (term.form_id, raw as u16);
                    shadowed.push((key, rpg.script_locals.remove(&key), rpg.script_ref_locals.remove(&key)));
                }
            }
            let rep = ScriptVm::execute(&item.result_script, &item.result_refs, esm, rpg, &ctx);
            for (key, number, reference) in shadowed.into_iter().rev() {
                rpg.script_locals.remove(&key);
                rpg.script_ref_locals.remove(&key);
                if let Some(value) = number { rpg.script_locals.insert(key, value); }
                if let Some(id) = reference { rpg.script_ref_locals.insert(key, id); }
            }
            self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        session.show_result(item, esm, rpg, scene.cell_form_id);
        Some(out)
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
            None,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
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
        self.on_hit_with_limb(
            victim_ref_id,
            victim_base_id,
            attacker_id,
            weapon_id,
            None,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        )
    }

    /// Supply the resolved limb when available. The old entry point can recover only a
    /// single unambiguous damage change since the previous observation.
    #[allow(clippy::too_many_arguments)]
    pub fn on_hit_with_limb(
        &mut self,
        victim_ref_id: u32,
        victim_base_id: u32,
        attacker_id: u32,
        weapon_id: Option<u32>,
        limb: Option<crate::layer3::Limb>,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        if victim_ref_id == PLAYER_REF_ID {
            let location = limb
                .and_then(|l| crate::layer3::bptd_part_entry(esm, victim_base_id, false, l))
                .map(|p| i32::from(p.part_type));
            let frame = std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut();
            let activity = frame.actors.entry(PLAYER_REF_ID).or_default();
            activity.hit_location = location;
            activity.attacker = (attacker_id != 0).then_some(attacker_id);
        } else if let Some(rt) = runtimes.iter().find(|rt| rt.form_id == victim_ref_id) {
            use openbryo_formats::factions::{REACTION_ALLY, REACTION_FRIEND};
            let before = rpg.world_snapshot.actors.get(&victim_ref_id);
            let limb = limb.or_else(|| {
                let old = &before?.limb_conditions;
                let mut changes = crate::layer3::Limb::ALL
                    .into_iter()
                    .filter(|l| rt.limb_conditions[l.index()] < old[l.index()]);
                let single = changes.next()?;
                changes.next().is_none().then_some(single)
            });
            let creature =
                before.map_or_else(|| esm.creatures.contains_key(&victim_base_id), |s| s.is_creature);
            let part = limb
                .and_then(|l| crate::layer3::bptd_part_entry(esm, victim_base_id, creature, l))
                .map(|p| i32::from(p.part_type));
            let victim = crate::script::script_ref_factions(esm, rpg, victim_ref_id, victim_base_id);
            let attacker = if attacker_id == PLAYER_REF_ID {
                crate::combat::player_factions_with_disguise(rpg)
            } else {
                crate::script::script_ref_factions(esm, rpg, attacker_id, 0)
            };
            let relation = rpg.faction_runtime.reaction_between(Some(esm), &victim, &attacker);
            let friendly = attacker_id != 0
                && attacker_id != victim_ref_id
                && (matches!(relation, REACTION_ALLY | REACTION_FRIEND)
                    || (attacker_id == PLAYER_REF_ID && crate::combat::is_player_side(rpg, victim_ref_id)))
                && !(attacker_id == PLAYER_REF_ID
                    && victim.iter().any(|(f, _)| rpg.pc_enemy_factions.contains(f)))
                && !rpg.script_locals.get(&(victim_ref_id, 0xFF24)).is_some_and(|v| *v != 0.0);
            // Update the victim before dispatch, including references with no OnHit script.
            let world = std::sync::Arc::make_mut(&mut rpg.world_snapshot);
            if let Some(state) = world.actors.get_mut(&victim_ref_id) {
                state.health = rt.hp;
                state.max_health = rt.max_hp;
                state.dead = rt.state == ActorAiState::Dead;
                state.limb_conditions = rt.limb_conditions;
            }
            let activity = world.condition_frame_mut().actors.entry(victim_ref_id).or_default();
            activity.hit_location = part;
            activity.attacker = (attacker_id != 0).then_some(attacker_id);
            activity.friend_hits = if friendly { activity.friend_hits.saturating_add(1) } else { 0 };
        }
        let mut out = DirectorTickOutput::default();
        // Weapon OnHit is a separate item event. Its owner is the attacking
        // actor, and its target is the actual impact, even on an unscripted actor.
        if let Some(wid) = weapon_id.filter(|id| {
            attacker_id != 0 && victim_ref_id != 0 && esm.weapons.contains_key(id)
        }) {
            out.merge(self.dispatch_item_lifecycle_block(
                BLOCK_ON_HIT, wid, attacker_id, Some((victim_ref_id, victim_base_id)),
                scene, esm, rpg, radiant, runtimes, player_pos, hour,
            ));
        }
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
            None,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx_hit);
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);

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
                None,
            );
            let rep2 = ScriptVm::execute_script_record(sc, esm, rpg, ctx_with);
            self.apply_report(rep2, scene, esm, rpg, radiant, runtimes, player_pos, hour, &mut out);
        }
        out
    }

    /// Manually enqueue a `Say` / `SayTo` / `StartConversation` request onto the live scene queue.
    pub fn enqueue_say_request(
        &mut self,
        req: SayRequest,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
    ) -> bool {
        // A bound device can explicitly start an interactive greeting after
        // its own message. Ordinary Say/SayTo and concrete dialogue topics
        // retain their scene semantics, including all speaker conditions.
        if req.kind == SayKind::StartConversation && req.target_ref_id == Some(PLAYER_REF_ID)
            && rpg.talking_activator_actor(req.speaker_ref_id).is_some()
            && esm.dialogue().topics.get(&req.topic_id)
                .is_some_and(|t| t.edid.eq_ignore_ascii_case("GREETING"))
        {
            let Some(device) = scene.activators.iter().find(|a| a.form_id == req.speaker_ref_id
                && esm.talking_activators.contains_key(&a.base_id)) else { return false };
            if self.pending_talking_activator.is_some() || !rpg.is_ref_enabled(esm, device.form_id)
                || rpg.destroyed_refs.contains(&device.form_id)
                || DialogueSession::through_activator(device.form_id, scene, esm, rpg).is_none()
            {
                return false;
            }
            self.queue_talking_activator(device.form_id, device.base_id, PLAYER_REF_ID, esm, rpg);
            return self.pending_talking_activator == Some(device.form_id);
        }
        if let Some(line) = resolve_scene_line(&req, scene, esm, rpg) {
            self.scene_queue.push_back(line);
            true
        } else {
            // Gamebryo still dispatches `Begin SayToDone <topic>` when a `Say`/`SayTo`
            // has zero matching `INFO`s (e.g., skipped faction slides in `NarratorScript`).
            if matches!(req.kind, SayKind::Say | SayKind::SayTo) {
                let speaker_base_id = scene
                    .actors
                    .iter()
                    .find(|a| a.form_id == req.speaker_ref_id)
                    .map(|a| a.base_id)
                    .or_else(|| {
                        scene
                            .activators
                            .iter()
                            .find(|a| {
                                a.form_id == req.speaker_ref_id
                                    && esm.talking_activators.contains_key(&a.base_id)
                            })
                            .map(|a| a.base_id)
                    })
                    .or_else(|| esm.persistent_actors.get(&req.speaker_ref_id).map(|p| p.base_id))
                    .or_else(|| {
                        esm.npcs
                            .contains_key(&req.speaker_ref_id)
                            .then_some(req.speaker_ref_id)
                    });
                if let Some(base_id) = speaker_base_id {
                    if esm
                        .resolve_object_script(base_id)
                        .and_then(|sid| esm.scripts.get(&sid))
                        .is_some_and(|sc| {
                            inspect_scda_blocks(&sc.bytecode).contains(&BLOCK_SAY_TO_DONE)
                        })
                    {
                        self.silent_say_to_done.push_back((
                            req.speaker_ref_id,
                            base_id,
                            req.target_ref_id,
                            req.topic_id,
                        ));
                    }
                }
            }
            false
        }
    }

    /// `Actor.StartConversation Player, <Topic>` opens interactive dialogue with the player
    /// starting at `<Topic>` (or `GREETING` if `GREETING` is passed), rather than playing a
    /// non-interactive floating subtitle line.
    fn enqueue_script_player_conversation(
        &mut self,
        req: &SayRequest,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
        runtimes: &[ActorRuntime],
        out: &mut DirectorTickOutput,
    ) -> bool {
        if req.kind != SayKind::StartConversation
            || req.target_ref_id != Some(PLAYER_REF_ID)
            || rpg.talking_activator_actor(req.speaker_ref_id).is_some()
        {
            return false;
        }
        let Some(idx) = scene.actors.iter().position(|a| a.form_id == req.speaker_ref_id) else {
            return false;
        };
        let actor = &scene.actors[idx];
        let Some(rt) = runtimes.get(idx) else {
            return false;
        };
        if rt.form_id != actor.form_id
            || !rt.is_alive_active()
            || rt.hostile
            || !rpg.is_ref_enabled(esm, actor.form_id)
        {
            return false;
        }
        let topic = crate::radiant::specific_topic(esm, Some(req.topic_id));
        if DialogueSession::package_topic(esm, rpg, actor, scene.cell_form_id, topic).is_none() {
            return false;
        }
        self.greet_packages.remove(&actor.form_id);
        if let Some(tid) = topic {
            self.greet_topics.insert(actor.form_id, tid);
        } else {
            self.greet_topics.remove(&actor.form_id);
        }
        if !self.pending_force_greets.contains(&actor.form_id) {
            self.pending_force_greets.push_back(actor.form_id);
        }
        out.force_greet_refs.push(actor.form_id);
        true
    }

    /// A script can address a TACT directly with `StartConversation Player GREETING`.
    /// In the original game this invokes the device's own `OnActivate` handler first.
    /// Only recognize the narrow self-binding pattern used by those intercoms. The
    /// handler still runs through the normal VM and activation path, so its conditions,
    /// binding target and native action remain authoritative.
    #[allow(clippy::too_many_arguments)]
    fn enqueue_script_talking_activator(
        &mut self,
        req: &SayRequest,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
        out: &mut DirectorTickOutput,
    ) -> bool {
        if req.kind != SayKind::StartConversation
            || req.target_ref_id != Some(PLAYER_REF_ID)
            || !esm
                .dialogue()
                .topics
                .get(&req.topic_id)
                .is_some_and(|t| t.edid.eq_ignore_ascii_case("GREETING"))
        {
            return false;
        }
        let Some(device) = scene
            .activators
            .iter()
            .find(|a| a.form_id == req.speaker_ref_id
                && esm.talking_activators.contains_key(&a.base_id))
        else {
            return false;
        };
        // A prior SetTalkingActivatorActor is handled by the existing queue path.
        if rpg.talking_activator_actor(device.form_id).is_some() {
            return false;
        }
        let Some(script_id) = esm.resolve_object_script(device.base_id) else {
            return false;
        };
        let Some(script) = esm.scripts.get(&script_id) else {
            return false;
        };
        if !script.calls_on_self(BLOCK_ON_ACTIVATE, FN_SET_TALKING_ACTIVATOR_ACTOR)
            || !script.calls_on_self(BLOCK_ON_ACTIVATE, FN_ACTIVATE)
        {
            return false;
        }
        // This request is recognized as the device's native activation even when
        // the current script conditions reject it. Do not fall through to a
        // synthetic direct dialogue line.
        if self.pending_talking_activator.is_some()
            || !rpg.is_ref_enabled(esm, device.form_id)
            || rpg.destroyed_refs.contains(&device.form_id)
        {
            return true;
        }
        let activation = self.on_activate(
            device.form_id,
            device.base_id,
            PLAYER_REF_ID,
            scene,
            esm,
            rpg,
            radiant,
            runtimes,
            player_pos,
            hour,
        );
        out.merge(activation);
        true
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
        let mut silent_hops = 0u32;
        while self.current_scene_line.is_none() {
            if let Some(next) = self.scene_queue.pop_front() {
                self.current_scene_line = Some(next);
                break;
            }
            if silent_hops >= 64 {
                break;
            }
            let Some((spk_ref, spk_base, target_ref, topic_id)) =
                self.silent_say_to_done.pop_front()
            else {
                break;
            };
            silent_hops += 1;
            if let Some(sid) = esm.resolve_object_script(spk_base) {
                if let Some(sc) = esm.scripts.get(&sid) {
                    let self_pos = self
                        .find_ref_pos(spk_ref, scene, runtimes)
                        .unwrap_or(player_pos);
                    let ctx = self.build_context(
                        spk_ref,
                        spk_ref,
                        spk_base,
                        self_pos.to_array(),
                        player_pos,
                        scene,
                        runtimes,
                        hour,
                        0.0,
                        Some(BLOCK_SAY_TO_DONE),
                        Some(topic_id),
                        None,
                        target_ref.unwrap_or(PLAYER_REF_ID),
                        None,
                    );
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
                }
            }
        }

        let mut finished_line: Option<ActiveSceneLine> = None;
        let mut begin_exec: Option<(u32, u32, Vec<CompiledScript>)> = None;

        if let Some(line) = self.current_scene_line.as_mut() {
            if !line.started {
                line.started = true;
                self.total_scenes_played += 1;
                if line.is_say_once {
                    rpg.said_infos.insert(line.info_form_id);
                }
                if !line.begin_scripts.is_empty() {
                    begin_exec = Some((
                        line.speaker_ref_id,
                        line.speaker_base_id,
                        line.begin_scripts.clone(),
                    ));
                }
                out.speech_starts.push(line.speech_event());
            }

            // Smoothly orient speaker head (and root only when idle & >42°) toward target (and vice versa).
            if let Some(spk_idx) = scene
                .actors
                .iter()
                .position(|a| a.form_id == line.speaker_ref_id)
            {
                let player_eye = Vec3::new(player_pos.x, player_pos.y, player_pos.z + 104.0);
                let target_eye = line
                    .target_ref_id
                    .and_then(|tid| {
                        if tid == PLAYER_REF_ID {
                            Some(player_eye)
                        } else {
                            scene
                                .actors
                                .iter()
                                .position(|a| a.form_id == tid)
                                .map(|idx| {
                                    let a = &scene.actors[idx];
                                    let p = runtimes[idx].pos;
                                    Vec3::new(
                                        p.x,
                                        p.y,
                                        p.z + a.local_height * if a.is_creature { 0.68 } else { 0.86 },
                                    )
                                })
                        }
                    })
                    .unwrap_or(player_eye);
                let spk_pos = runtimes[spk_idx].pos;
                let spk_actor = &scene.actors[spk_idx];
                apply_actor_gaze_toward(&mut runtimes[spk_idx], spk_actor, target_eye, dt, 6.5);
                runtimes[spk_idx].slew_head_gaze(dt);

                if let Some(tgt_id) = line.target_ref_id {
                    if let Some(tgt_idx) = scene.actors.iter().position(|a| a.form_id == tgt_id) {
                        if tgt_idx != spk_idx {
                            let spk_eye = Vec3::new(
                                spk_pos.x,
                                spk_pos.y,
                                spk_pos.z
                                    + spk_actor.local_height
                                        * if spk_actor.is_creature { 0.68 } else { 0.86 },
                            );
                            apply_actor_gaze_toward(
                                &mut runtimes[tgt_idx],
                                &scene.actors[tgt_idx],
                                spk_eye,
                                dt,
                                6.0,
                            );
                            runtimes[tgt_idx].slew_head_gaze(dt);
                        }
                    }
                }
            }

            line.elapsed_secs += dt;
            if line.elapsed_secs >= line.duration_secs {
                if let Some((number, text)) = line.remaining_responses.pop_front() {
                    line.response_num = number;
                    line.text = text;
                    line.duration_secs = subtitle_duration(&line.text);
                    line.elapsed_secs = 0.0;
                    out.speech_starts.push(line.speech_event());
                } else {
                    finished_line = self.current_scene_line.take();
                }
            }
        }

        // The next response can start between two full snapshot refreshes.
        self.sample_dialogue(rpg, None);
        // Execute `INFO` Begin scripts immediately when line starts speaking.
        if let Some((spk_ref, spk_base, scripts)) = begin_exec {
            let self_pos = self
                .find_ref_pos(spk_ref, scene, runtimes)
                .unwrap_or(player_pos);
            for rs in &scripts {
                let ctx = self.build_context(
                    spk_ref,
                    spk_ref,
                    spk_base,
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
                    None,
                );
                let rep = ScriptVm::execute_compiled(rs, esm, rpg, &ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
            }
        }

        if let Some(done) = finished_line {
            // 1. Run `INFO` End scripts for the finished scene line (drives `VCG01Intro` & all `SayTo` chains!)
            let self_pos = self
                .find_ref_pos(done.speaker_ref_id, scene, runtimes)
                .unwrap_or(player_pos);
            for rs in &done.end_scripts {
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
                    None,
                );
                let rep = ScriptVm::execute_compiled(rs, esm, rpg, &ctx);
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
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
                        None,
                    );
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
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
                self.enqueue_say_request(req, scene, esm, rpg);
            }

            // Immediately start the next queued line (or skip silent SayToDone hops) on the same tick
            if self.current_scene_line.is_none()
                && (!self.scene_queue.is_empty() || !self.silent_say_to_done.is_empty())
            {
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
        // A streamed placement must receive its OnLoad before the first
        // trigger-enter event can enable it, including between 4 Hz ticks.
        for act in &scene.activators {
            let (id, base) = (act.form_id, act.base_id);
            if self.fired_onload.contains(&id) || !esm.initially_disabled_refs.contains(&id) {
                continue;
            }
            if Self::model_load_eligible(esm, rpg, id, base)
                || Self::awaiting_self_enable(esm, rpg, id, base)
            {
                if let Some(sc) = esm.resolve_object_script(base).and_then(|sid| esm.scripts.get(&sid)) {
                    self.fired_onload.insert(id);
                    let ctx = self.build_context(id, id, base, act.pos.to_array(), player_pos,
                        scene, runtimes, hour, 0.0, Some(BLOCK_ON_LOAD), None, None,
                        PLAYER_REF_ID, None);
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
                }
            }
        }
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
            if tv.script_id == 0 || !rpg.is_ref_enabled(esm, tv.form_id) {
                continue;
            }
            // Apply the trigger's authored device state before its first
            // containment test, including at stream boundaries. A later
            // OnTriggerEnter can legitimately make the device usable again.
            let arriving = !self.trigger_inside.contains_key(&tv.form_id);
            if (arriving || !self.object_groups.is_empty()) && !self.loaded_script_triggers.contains(&tv.form_id) {
                if let Some(sc) = esm.scripts.get(&tv.script_id).filter(|sc| {
                    self.object_groups.keys().any(|&id| sc.selects_model_on_load(id))
                        || (arriving && sc.gates_activation_on_load(|id| {
                            scene.activators.iter().any(|a| a.form_id == id)
                        }))
                        || (arriving && esm.base_objects.get(&tv.base_id).is_some_and(|b| {
                            &b.sig == b"ACTI" && b.model.is_none() && b.script_id == Some(tv.script_id)
                        }) && sc.stages_actor_on_load(|actor, dest| {
                            (esm.persistent_actors.contains_key(&actor)
                                || scene.actors.iter().any(|a| a.form_id == actor))
                                && scene.markers.iter().any(|m| m.form_id == dest)
                        }))
                }) {
                    self.loaded_script_triggers.insert(tv.form_id);
                    let ctx = self.build_context(tv.form_id, tv.form_id, tv.base_id, tv.pos.to_array(),
                        player_pos, scene, runtimes, hour, 0.0, Some(BLOCK_ON_LOAD), None, None,
                        PLAYER_REF_ID, None);
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
                    if !rpg.is_ref_enabled(esm, tv.form_id) { continue; }
                }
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
            let mut left: Vec<u32> = prev
                .iter()
                .copied()
                .filter(|id| !now_inside.contains(id))
                .collect();
            left.sort_unstable();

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
            None,
        );
        let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
        if rep.blocks_entered > 0 {
            self.total_triggers_fired += 1;
            out.triggers_fired += 1;
        }
        self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
    }

    /// Step all active timed scripted `MGEF` effects on `rpg.active_script_effects`, firing
    /// `Begin ScriptEffectStart` (`0x0011`), `Begin ScriptEffectUpdate` (`0x0013`), and
    /// `Begin ScriptEffectFinish` (`0x0012`) cleanly across frame ticks!
    #[allow(clippy::too_many_arguments)]
    fn step_script_effects(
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
        if rpg.active_script_effects.is_empty() {
            return;
        }
        let mut effects = std::mem::take(&mut rpg.active_script_effects);
        let mut remaining = Vec::with_capacity(effects.len());

        for mut eff in effects.drain(..) {
            let Some(sc) = esm.scripts.get(&eff.script_id) else {
                continue;
            };
            let pos = if eff.target_ref_id == PLAYER_REF_ID {
                player_pos
            } else {
                self.find_ref_pos(eff.target_ref_id, scene, runtimes)
                    .unwrap_or(player_pos)
            };

            if !eff.started {
                eff.started = true;
                let ctx = self.build_context(
                    eff.mgef_id ^ eff.target_ref_id,
                    eff.target_ref_id,
                    eff.target_base_id,
                    pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    dt,
                    Some(BLOCK_SCRIPT_EFFECT_START),
                    None,
                    None,
                    PLAYER_REF_ID,
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                if rep.blocks_entered > 0 {
                    *self
                        .block_type_counts
                        .entry(BLOCK_SCRIPT_EFFECT_START)
                        .or_insert(0) += rep.blocks_entered as u64;
                }
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
            }

            eff.elapsed_secs += dt;
            if eff.duration_secs > 0.0 && eff.elapsed_secs < eff.duration_secs {
                let ctx = self.build_context(
                    eff.mgef_id ^ eff.target_ref_id,
                    eff.target_ref_id,
                    eff.target_base_id,
                    pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    dt,
                    Some(BLOCK_SCRIPT_EFFECT_UPDATE),
                    None,
                    None,
                    PLAYER_REF_ID,
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                if rep.blocks_entered > 0 {
                    *self
                        .block_type_counts
                        .entry(BLOCK_SCRIPT_EFFECT_UPDATE)
                        .or_insert(0) += rep.blocks_entered as u64;
                }
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
                remaining.push(eff);
            } else {
                let ctx = self.build_context(
                    eff.mgef_id ^ eff.target_ref_id,
                    eff.target_ref_id,
                    eff.target_base_id,
                    pos.to_array(),
                    player_pos,
                    scene,
                    runtimes,
                    hour,
                    dt,
                    Some(BLOCK_SCRIPT_EFFECT_FINISH),
                    None,
                    None,
                    PLAYER_REF_ID,
                    None,
                );
                let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                if rep.blocks_entered > 0 {
                    *self
                        .block_type_counts
                        .entry(BLOCK_SCRIPT_EFFECT_FINISH)
                        .or_insert(0) += rep.blocks_entered as u64;
                }
                self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
            }
        }
        // Preserve any new script effects queued during start/update/finish execution!
        let newly_added = std::mem::take(&mut rpg.active_script_effects);
        remaining.extend(newly_added);
        rpg.active_script_effects = remaining;
    }

    /// Detect actors entering or exiting active combat so `Begin OnStartCombat` (`0x0019`)
    /// and `Begin OnCombatEnd` (`0x000C`) fire reliably without manual polling!
    #[allow(clippy::too_many_arguments)]
    fn step_combat_lifecycle(
        &mut self,
        hour: f32,
        player_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        out: &mut DirectorTickOutput,
    ) {
        let mut now_in_combat = HashMap::new();
        let mut started = Vec::new();
        let mut ended = Vec::new();
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            // A faction can be hostile without the actor having engaged anyone.
            // Only an acquired opponent gives OnStartCombat a valid event target.
            let target = rt.combat_target.filter(|&other| rt.is_alive_active()
                && rt.unconscious_timer <= 0.0 && other != 0 && other != a.form_id);
            if let Some(opponent) = target {
                let base = if opponent == PLAYER_REF_ID {
                    Some(crate::polish::PLAYER_BASE_ID)
                } else {
                    scene.actors.iter().find(|a| a.form_id == opponent).map(|a| a.base_id)
                        .or_else(|| rpg.world_actors.get(opponent).map(|p| p.base_id))
                        .or_else(|| esm.persistent_actors.get(&opponent).map(|a| a.base_id))
                };
                now_in_combat.insert(a.form_id, (opponent, base));
                if !self.in_combat_actors.contains_key(&a.form_id) {
                    started.push((a.form_id, a.base_id, rt.pos.to_array(), opponent, base));
                }
            } else if self.in_combat_actors.contains_key(&a.form_id) {
                ended.push((a.form_id, a.base_id));
            }
        }

        for (ref_id, base_id, pos, opponent, base) in started {
            if let Some(sid) = esm.resolve_object_script(base_id) {
                if let Some(sc) = esm.scripts.get(&sid) {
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
                        Some(BLOCK_ON_START_COMBAT),
                        Some(opponent),
                        base,
                        opponent,
                        None,
                    );
                    let rep = ScriptVm::execute_script_record(sc, esm, rpg, ctx);
                    if rep.blocks_entered > 0 {
                        *self
                            .block_type_counts
                            .entry(BLOCK_ON_START_COMBAT)
                            .or_insert(0) += rep.blocks_entered as u64;
                    }
                    self.apply_report(rep, scene, esm, rpg, radiant, runtimes, player_pos, hour, out);
                }
            }
        }
        for (ref_id, base_id) in ended {
            let sub = self.on_combat_end(
                ref_id,
                base_id,
                scene,
                esm,
                rpg,
                radiant,
                runtimes,
                player_pos,
                hour,
            );
            out.merge(sub);
        }
        self.in_combat_actors = now_in_combat;
    }

    fn refresh_active_quests(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        self.active_quest_ids.clear();
        for q in &rpg.quests {
            if !rpg.stopped_quests.contains(&q.quest_id)
                && !rpg.failed_quests.contains(&q.quest_id)
                && !self.active_quest_ids.contains(&q.quest_id)
            {
                self.active_quest_ids.push(q.quest_id);
            }
        }
        // Include any Start Game Enabled quests with scripts unless explicitly stopped/failed.
        for qrec in esm.start_game_enabled_quests() {
            if qrec.script_id.is_some()
                && !self.active_quest_ids.contains(&qrec.form_id)
                && !rpg.stopped_quests.contains(&qrec.form_id)
                && !rpg.failed_quests.contains(&qrec.form_id)
            {
                self.active_quest_ids.push(qrec.form_id);
            }
        }
    }

    fn find_ref_pos(&self, ref_id: u32, scene: &Scene, runtimes: &[ActorRuntime]) -> Option<Vec3> {
        if let Some(idx) = scene.actors.iter().position(|a| a.form_id == ref_id) {
            return Some(runtimes[idx].pos);
        }
        if let Some(target) = scene.target_bottles.iter().find(|t| t.form_id == ref_id) {
            return Some(target.pos);
        }
        if let Some(m) = scene.markers.iter().find(|m| m.form_id == ref_id) {
            return Some(m.pos);
        }
        if let Some(a) = scene.activators.iter().find(|a| a.form_id == ref_id) {
            return Some(a.pos);
        }
        if let Some(term) = scene.terminals.iter().find(|t| t.form_id == ref_id) {
            return Some(term.pos);
        }
        if let Some(f) = scene.furniture.iter().find(|f| f.form_id == ref_id) {
            return Some(f.pos);
        }
        if let Some(d) = scene.doors.iter().find(|d| d.form_id == ref_id) {
            return Some(d.pos);
        }
        if let Some(b) = scene.target_bottles.iter().find(|b| b.form_id == ref_id) {
            return Some(b.pos);
        }
        if let Some(d) = scene.swing_doors.iter().find(|d| d.refr_form_id == ref_id) {
            return Some(d.pos);
        }
        if let Some(c) = scene.containers.iter().find(|c| c.form_id == ref_id) {
            return Some(c.pos);
        }
        if let Some(it) = scene.world_items.iter().find(|it| it.form_id == ref_id) {
            return Some(it.pos);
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
        active_menu_mode: Option<u32>,
    ) -> ScriptContext {
        let mut talking_refs = Vec::new();
        if let Some(l) = &self.current_scene_line {
            talking_refs.push(l.speaker_ref_id);
        }
        let mut combat_refs = Vec::new();
        let mut alerted_refs = Vec::new();
        let mut actor_positions = Vec::with_capacity(scene.actors.len());
        let mut actor_angles = Vec::with_capacity(scene.actors.len());
        let mut actor_knocked_states = Vec::new();
        let mut actor_limb_conditions = Vec::with_capacity(scene.actors.len());
        let mut playing_anims = Vec::new();
        let mut playing_idles = Vec::new();
        for (a, rt) in scene.actors.iter().zip(runtimes.iter()) {
            // A script may already have moved an actor away while its slot is retained.
            if rt.state != ActorAiState::Inactive {
                actor_positions.push((a.form_id, rt.pos.to_array()));
            }
            actor_angles.push((
                a.form_id,
                [
                    rt.pitch_rad.to_degrees().rem_euclid(360.0),
                    rt.roll_rad.to_degrees().rem_euclid(360.0),
                    rt.yaw_rad.to_degrees().rem_euclid(360.0),
                ],
            ));
            let ks = rt.knocked_state();
            if ks > 0 {
                actor_knocked_states.push((a.form_id, ks));
            }
            actor_limb_conditions.push((a.form_id, rt.limb_conditions));
            if let Some(g) = rt.active_anim_group.filter(|_| rt.is_alive_active()) {
                playing_anims.push((a.form_id, g));
            }
            if rt.active_idle_edid.is_some() {
                playing_idles.push(a.form_id);
            }
            if rt.is_alive_active()
                && rt.unconscious_timer <= 0.0
                && matches!(rt.state, ActorAiState::Attack | ActorAiState::Chase)
            {
                if let Some(target) = rt.combat_target {
                    combat_refs.push((a.form_id, target));
                    alerted_refs.push(a.form_id);
                }
            }
        }
        // OnLoad and trigger-enter blocks can run before the first world snapshot.
        actor_positions.extend(scene.activators.iter().map(|a| (a.form_id, a.pos.to_array())));
        actor_positions.extend(scene.terminals.iter().map(|t| (t.form_id, t.pos.to_array())));
        let active_imods = self.imad_state.active_ids();
        let terminal = scene.terminals.iter().find(|t| t.form_id == self_ref_id);
        ScriptContext {
            owner_id,
            self_ref_id,
            self_base_id,
            current_cell_id: scene.cell_form_id,
            current_worldspace_id: if scene.is_interior {
                None
            } else {
                self.current_worldspace_id
            },
            current_hour: hour,
            block_filter,
            event_param_id,
            event_param_base_id,
            action_ref_id,
            container_ref_id: None,
            linked_ref_id: terminal.and_then(|t| t.linked_ref_id).or_else(|| {
                scene.markers.iter().find(|m| m.form_id == self_ref_id).and_then(|m| m.linked_ref_id)
            }),
            parent_ref_id: None,
            last_hit_location: -1,
            seconds_passed,
            last_button_pressed: self.last_button_pressed.filter(|_| {
                self.message_source == Some(self_ref_id)
            }),
            self_pos,
            player_pos: player_pos.to_array(),
            actor_positions,
            actor_angles,
            actor_knocked_states,
            actor_limb_conditions,
            playing_anims,
            playing_idles,
            talking_refs,
            combat_refs,
            alerted_refs,
            active_imods,
            player_controls: self.player_controls,
            is_interior: scene.is_interior,
            player_sneaking: false,
            active_menu_mode,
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
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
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
        out.terminal_back_steps += rep.terminal_back_steps;
        if rep.consumed_button_press {
            self.last_button_pressed = None;
            self.message_source = None;
        }
        for patch in rep.control_patches {
            if patch.disable {
                self.player_controls.apply_disable(&patch.flags);
            } else {
                self.player_controls.apply_enable(&patch.flags);
            }
        }
        for (imod_id, apply) in rep.imod_events {
            if apply {
                self.imad_state.apply(imod_id);
            } else {
                self.imad_state.remove(imod_id);
            }
        }
        for sp in rep.splatter_events {
            self.imad_state.apply_splatter(sp);
        }
        if let Some(imgs_id) = rep.set_image_space {
            self.imad_state.set_image_space(imgs_id);
        }
        for (target_ref, shader_id, play, duration) in rep.magic_shader_events {
            if play {
                self.imad_state.play_magic_shader(target_ref, shader_id, duration);
            } else {
                self.imad_state.stop_magic_shader(target_ref, shader_id);
            }
        }
        for intensity in rep.trigger_hit_shaders {
            self.imad_state.trigger_hit_shader(intensity);
        }
        if rep.request_exit_game {
            out.request_exit_game = true;
        }
        if rep.set_vats_target.is_some() {
            out.set_vats_target = rep.set_vats_target;
        }
        for (mid, source) in rep.queued_messages {
            self.pending_mesg_queue.push_back((mid, (source != 0).then_some(source)));
            out.queued_messages.push(mid);
        }
        for hook in rep.chargen_hooks {
            self.pending_chargen_hooks.push_back(hook);
            out.chargen_hooks.push(hook);
        }
        for bink in rep.play_binks {
            self.pending_binks.push_back(bink.clone());
            out.play_binks.push(bink);
        }
        for (_mid, fname) in rep.music_requests {
            self.current_music_track = if fname.is_empty() { None } else { Some(fname.clone()) };
            out.music_changes.push(fname);
        }
        for flst in rep.open_recipe_menus {
            self.pending_recipe_menus.push_back(flst);
            out.recipe_menus.push(flst);
        }
        for fg_ref in rep.force_greet_refs {
            if !self.pending_force_greets.contains(&fg_ref) {
                self.pending_force_greets.push_back(fg_ref);
            }
            out.force_greet_refs.push(fg_ref);
        }
        for sw in rep.swap_textures {
            if let Some(path) = crate::script::swap_texture_path(&sw.texture_path) {
                self.active_swap_textures.insert(crate::TextureTarget {
                    reference: sw.target_ref_id,
                    node: sw.node_name.to_ascii_lowercase(),
                }, path);
            }
            out.swap_textures.push(sw);
        }
        for tid in rep.added_topics {
            rpg.known_topics.insert(tid);
        }
        for (actor_ref, pkg_opt) in rep.script_packages {
            // An outstanding offer belongs to the old invocation, even when a
            // script assigns the very same package again before the UI opens.
            if self.greet_packages.remove(&actor_ref).is_some() {
                self.pending_force_greets.retain(|&id| id != actor_ref);
            }
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                radiant.set_override_package(idx, pkg_opt);
            }
        }
        for actor_ref in rep.evaluate_package_refs {
            let script_pkg = crate::radiant::script_package(rpg, actor_ref);
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                if radiant.evaluate_package_clear_script_override(idx, script_pkg, esm) {
                    rpg.script_locals
                        .remove(&(actor_ref, crate::radiant::SCRIPT_PACKAGE_SLOT));
                    if let Some(pl) = rpg.world_actors.placements.get_mut(&actor_ref) {
                        pl.active_pack_id = None;
                    }
                }
            } else if let Some(pid) = script_pkg {
                let must_complete = esm
                    .packages
                    .get(&pid)
                    .is_some_and(|p| p.flags & 0x0000_0004 != 0);
                if !must_complete {
                    rpg.script_locals
                        .remove(&(actor_ref, crate::radiant::SCRIPT_PACKAGE_SLOT));
                    if let Some(pl) = rpg.world_actors.placements.get_mut(&actor_ref) {
                        pl.active_pack_id = None;
                    }
                }
            }
        }
        for cmd in rep.look_commands {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == cmd.actor_ref_id) {
                radiant.set_look_target(idx, cmd.target_ref_id);
            }
        }
        for (actor_ref, idle_edid) in rep.play_idles {
            let idle = esm.find_idle_by_edid(&idle_edid);
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].active_idle_edid = Some(idle_edid.clone());
                let low = idle_edid.to_ascii_lowercase();
                if low.contains("sit") || low.contains("chair") {
                    runtimes[idx].state = ActorAiState::Sit;
                }
            }
            if let Some(idle) = idle {
                out.play_idles.push(IdlePlayback { actor_ref, idle_id: idle.form_id, player_first_person: None });
            }
        }
        let toggled_enable = !rep.disabled_refs.is_empty() || !rep.enabled_refs.is_empty();
        if toggled_enable {
            self.pending_arrivals = true;
            // Reconcile every touched ref from `rpg.is_ref_enabled` (and full scene when XESP chains exist)
            // so `Enable` followed by `Disable` in the same report is order-independent.
            if !esm.enable_parents.is_empty() {
                crate::rpg::sync_actor_enable_states(scene, esm, rpg, runtimes);
            } else {
                for actor_ref in rep.disabled_refs.into_iter().chain(rep.enabled_refs) {
                    if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                        if rpg.is_ref_enabled(esm, actor_ref) {
                            if runtimes[idx].state == ActorAiState::Inactive {
                                runtimes[idx].state = ActorAiState::Idle;
                                runtimes[idx].update_aabb_public(&scene.actors[idx]);
                            }
                        } else if runtimes[idx].state != ActorAiState::Dead {
                            runtimes[idx].state = ActorAiState::Inactive;
                            runtimes[idx].hostile = false;
                        }
                    }
                }
            }
        }
        let cur_node = PortalNode::from_scene(scene, esm);
        for (actor_ref, dest_ref) in rep.moved_refs {
            let with_fade = rep
                .fade_move_refs
                .iter()
                .any(|&(a, d)| a == actor_ref && d == dest_ref);
            let local = if dest_ref == PLAYER_REF_ID { Some(player_pos) }
                else { self.find_ref_pos(dest_ref, scene, runtimes) };
            let destination = if let Some(target) = rpg.world_actors.get(dest_ref)
                .filter(|p| !crate::portal::WorldActorRegistry::placement_matches_scene(p, scene, esm))
            {
                Some(((target.cell_id, target.cell_name.clone(), target.world_edid.clone()), target.pos))
            } else if let Some(point) = local {
                let p = point.to_array();
                let info = match cur_node {
                    Some(PortalNode::Worldspace(wid)) => esm.worlds.iter().position(|w| w.form_id == wid)
                        .map(|world_idx| describe_owner_at_pos(esm, openbryo_formats::esm::DoorOwner::World { world_idx }, p)),
                    _ => None,
                }.unwrap_or_else(|| crate::portal::scene_cell_identity(scene, esm));
                Some((info, p))
            } else if let Some(target) = rpg.world_actors.get(dest_ref) {
                Some(((target.cell_id, target.cell_name.clone(), target.world_edid.clone()), target.pos))
            } else {
                esm.door_owners.get(&dest_ref).zip(esm.persistent_positions.get(&dest_ref))
                    .map(|(&owner, &p)| (describe_owner_at_pos(esm, owner, p), p))
            };
            let Some(((cid, cname, wedid), p)) = destination else { continue };
            if !p.iter().all(|v| v.is_finite()) { continue; }
            if actor_ref != PLAYER_REF_ID {
                self.move_actor(actor_ref, (cid, cname, wedid), p, None, scene, esm, rpg, runtimes, radiant);
            } else if local.is_some() && PortalNode::from_cell_id(esm, cid) == cur_node {
                out.player_move_target = Some(dest_ref);
                out.player_teleport = None;
                out.player_moved_to = Some(Vec3::from_array(p));
            } else if cid != 0 {
                let target = if wedid.is_empty() {
                    DoorCellTarget::Interior { edid: cname }
                } else {
                    let (gx, gy) = crate::streaming::world_pos_to_grid(p[0], p[1]);
                    DoorCellTarget::Exterior { world_edid: wedid, gx, gy }
                };
                out.player_move_target = Some(dest_ref);
                out.player_moved_to = None;
                out.player_teleport = Some((target, Vec3::from_array(p), None, with_fade));
            }
        }
        for (actor_ref, pos, rot_z_deg, cell_or_world_id, is_world) in rep.positioned_refs {
            let Some(cid_or_wid) = cell_or_world_id else {
                continue;
            };
            let dest_node = if is_world {
                esm.find_world_by_id(cid_or_wid)
                    .map(|w| PortalNode::Worldspace(w.form_id))
            } else {
                PortalNode::from_cell_id(esm, cid_or_wid)
            };
            let is_cross_node = match (cur_node, dest_node) {
                (Some(c), Some(d)) => c != d,
                (None, Some(_)) => true,
                _ => false,
            };
            let (dest_cid, dest_cname, dest_wedid) = if is_world {
                esm.find_world_by_id(cid_or_wid)
                    .map(|w| (w.form_id, w.edid.clone(), w.edid.clone()))
                    .unwrap_or_else(|| describe_cell_id(esm, cid_or_wid))
            } else {
                describe_cell_id(esm, cid_or_wid)
            };
            if is_cross_node && actor_ref == PLAYER_REF_ID && (!dest_cname.is_empty() || !dest_wedid.is_empty()) {
                let target = if dest_wedid.is_empty() {
                    DoorCellTarget::Interior { edid: dest_cname }
                } else {
                    let gx = (pos[0] / crate::terrain::CELL_SIZE).floor() as i32;
                    let gy = (pos[1] / crate::terrain::CELL_SIZE).floor() as i32;
                    DoorCellTarget::Exterior {
                        world_edid: dest_wedid,
                        gx,
                        gy,
                    }
                };
                out.player_move_target = None;
                out.player_moved_to = None;
                out.player_teleport = Some((target, Vec3::from_array(pos), Some(rot_z_deg), true));
            } else if actor_ref != PLAYER_REF_ID && dest_node.is_some() {
                self.move_actor(actor_ref, (dest_cid, dest_cname, dest_wedid), pos,
                    Some(rot_z_deg.to_radians()), scene, esm, rpg, runtimes, radiant);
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
        for (actor_ref, axis, deg) in rep.set_angles {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                let rad = deg.to_radians();
                match axis {
                    b'X' => runtimes[idx].pitch_rad = rad,
                    b'Y' => runtimes[idx].roll_rad = rad,
                    _ => runtimes[idx].yaw_rad = rad,
                }
                runtimes[idx].update_aabb_public(&scene.actors[idx]);
            }
        }
        for (actor_ref, sc) in rep.set_scales {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].scale_override = sc.clamp(0.1, 10.0);
                runtimes[idx].update_aabb_public(&scene.actors[idx]);
            }
        }
        for kb in rep.knockbacks {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == kb.target_ref_id) {
                if runtimes[idx].is_alive_active() {
                    runtimes[idx].apply_knockback(Vec3::from_array(kb.dir), kb.force);
                    let ks = runtimes[idx].knocked_state();
                    if ks > 0 {
                        rpg.actor_knocked_states.insert(kb.target_ref_id, ks);
                    }
                }
            }
        }
        for (actor_ref, kind) in rep.ash_piles {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].ash_pile_kind = kind;
                runtimes[idx].state = ActorAiState::Dead;
                runtimes[idx].hp = 0.0;
                runtimes[idx].hostile = false;
                runtimes[idx].death_anim_time = 2.0;
                let actor = &scene.actors[idx];
                rpg.record_actor_death(Some(esm), actor_ref, actor.base_id, Some(actor));
                let _ = rpg.ensure_actor_loot_initialized(actor);
                runtimes[idx].update_aabb_public(&scene.actors[idx]);
            }
        }
        for (actor_ref, csty_id) in rep.combat_style_overrides {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].combat_style_override = (csty_id != 0).then_some(csty_id);
            }
        }
        for (actor_ref, group_id) in rep.play_anim_groups {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].active_anim_group = Some(group_id);
                runtimes[idx].anim_group_timer = 2.5;
            } else if scene.activators.iter().find(|a| a.form_id == actor_ref)
                .and_then(|a| esm.resolve_object_script(a.base_id))
                .and_then(|sid| esm.scripts.get(&sid))
                .is_some_and(|sc| sc.has_model_groups() || sc.calls_on_self(0, 0x1013))
            {
                self.object_groups.insert(actor_ref, (group_id, 0.0));
            }
        }
        for actor_ref in rep.skip_anim_refs {
            self.object_groups.remove(&actor_ref);
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].active_anim_group = None;
                runtimes[idx].anim_group_timer = 0.0;
                runtimes[idx].active_idle_edid = None;
            }
        }
        for (actor_ref, alpha) in rep.actor_alphas {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].alpha = alpha.clamp(0.0, 1.0);
            }
        }
        for (actor_ref, sneak) in rep.force_sneak_updates {
            if actor_ref == PLAYER_REF_ID {
                out.player_force_sneak = Some(sneak);
            } else if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                runtimes[idx].sneaking = sneak;
            }
        }
        for nt in rep.navmesh_toggles {
            if let Some(fid) = nt.form_id {
                radiant.navmesh.set_navmesh_enabled(fid, nt.enabled);
            }
        }
        for (ref_id, enabled) in rep.path_link_toggles {
            radiant.navmesh.set_path_link_enabled(ref_id, enabled);
        }
        // Dialogue results can run while combat is paused. Apply health to the
        // live actor and keep a finite order on the shooter until the world ticks.
        for (id, health) in rep.actor_health_sets {
            if !health.is_finite() || health <= 0. || !rpg.is_ref_enabled(esm, id)
                || rpg.dead_actors.contains(&id) || rpg.destroyed_refs.contains(&id) { continue; }
            if let Some(rt) = runtimes.iter_mut().find(|rt| rt.form_id == id && rt.is_alive_active()) {
                rt.hp = health.min(rt.max_hp);
                rpg.script_locals.remove(&(id, 0x8000 | 16));
                if let Some(p) = rpg.world_actors.placements.get_mut(&id) { p.hp = rt.hp; }
                if let Some(c) = rpg.companions.get_mut(id) { c.hp = rt.hp; }
            }
        }
        for order in rep.actor_weapon_orders {
            let Some(target) = order.target_ref_id else { continue };
            let live = |id| runtimes.iter().position(|rt| rt.form_id == id && rt.is_alive_active()
                && rt.unconscious_timer <= 0. && rpg.is_ref_enabled(esm, id)
                && !rpg.dead_actors.contains(&id) && !rpg.destroyed_refs.contains(&id));
            let Some(i) = live(order.shooter_ref_id) else { continue };
            if target != order.shooter_ref_id && live(target).is_some() {
                runtimes[i].weapon_order = Some(order);
            }
        }
        out.weapon_fires.extend(rep.weapon_fires);
        out.detonate_explosives
            .extend(rep.detonate_placed_explosives);
        out.request_autosave |= rep.request_autosave;
        if rep.pipboy_radio_cmd.is_some() {
            out.pipboy_radio_cmd = rep.pipboy_radio_cmd;
        }
        out.detection_events.extend(rep.detection_events);
        for (attacker_ref, target_ref) in rep.combat_starts {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == attacker_ref) {
                if runtimes[idx].is_alive_active() && target_ref != attacker_ref {
                    runtimes[idx].combat_target = Some(target_ref);
                    runtimes[idx].hostile = target_ref == PLAYER_REF_ID;
                }
            }
        }
        for stop_ref in rep.combat_stops {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == stop_ref) {
                runtimes[idx].combat_target = None;
                runtimes[idx].hostile = false;
                if matches!(runtimes[idx].state, ActorAiState::Chase | ActorAiState::Attack) {
                    runtimes[idx].state = ActorAiState::Idle;
                }
            }
        }
        for alarm_ref in rep.stop_combat_alarms {
            self.stop_trespass(alarm_ref, rpg);
            if alarm_ref == PLAYER_REF_ID {
                for rt in runtimes.iter_mut() {
                    if rt.combat_target == Some(PLAYER_REF_ID) {
                        rt.combat_target = None;
                    }
                    rt.hostile = false;
                }
            } else if let Some(idx) = scene.actors.iter().position(|a| a.form_id == alarm_ref) {
                runtimes[idx].combat_target = None;
                runtimes[idx].hostile = false;
            }
        }
        let mut alarms = rep.assault_alarms;
        for (witness, perp, fac) in rep.trespass_alarms {
            if perp == PLAYER_REF_ID && self.trespass_escalates(witness, scene, esm, rpg, runtimes) {
                // Assemble local responders. Permanent faction hostility is a separate script action.
                alarms.push((witness, perp, fac));
            }
        }
        // Only an assault or an escalated trespass can mobilize allies.
        for (victim, perp, fac) in alarms {
            let victim_f = crate::script::script_ref_factions(esm, rpg, victim, 0);
            for (a, rt) in scene.actors.iter().zip(runtimes.iter_mut()) {
                if !rt.is_alive_active() || a.form_id == perp {
                    continue;
                }
                if perp == PLAYER_REF_ID
                    && (rt.following_player || crate::combat::is_player_side(rpg, a.form_id))
                {
                    continue;
                }
                let af = crate::script::script_ref_factions(esm, rpg, a.form_id, a.base_id);
                let assist = esm.actor_base_profile(a.base_id).map(|p| p.stats.assistance).unwrap_or(0);
                let r = rpg.faction_runtime.reaction_between(Some(esm), &af, &victim_f);
                let joins = a.form_id == victim
                    || (fac != 0 && af.iter().any(|(f, _)| *f == fac))
                    || (assist >= 1 && r == openbryo_formats::factions::REACTION_ALLY)
                    || (assist >= 2 && r == openbryo_formats::factions::REACTION_FRIEND);
                if joins {
                    rt.combat_target = Some(perp);
                    rt.hostile = perp == PLAYER_REF_ID;
                }
            }
        }
        let flee_secs = crate::combat::gmst_f(Some(esm), "fCombatFleeWaitTime", 30.0);
        for flee_ref in rep.force_flee_refs {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == flee_ref) {
                runtimes[idx].flee_timer = flee_secs;
            }
        }
        for (victim, killer) in rep.kill_requests {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == victim) {
                let _ = crate::combat::apply_lethal(Some(esm), rpg, &scene.actors[idx], &mut runtimes[idx], killer);
                runtimes[idx].update_aabb_public(&scene.actors[idx]);
            } else {
                let base = esm.persistent_actors.get(&victim).map(|m| m.base_id).unwrap_or(0);
                crate::combat::kill_unloaded(esm, rpg, victim, base, killer);
            }
        }
        for r in rep.resurrect_requests {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == r) {
                crate::combat::resurrect_actor(rpg, &scene.actors[idx], &mut runtimes[idx]);
            }
        }
        for (r, on) in rep.unconscious_requests {
            if let Some(idx) = scene.actors.iter().position(|a| a.form_id == r) {
                if on {
                    if runtimes[idx].is_alive_active() {
                        crate::combat::knock_unconscious(rpg, &scene.actors[idx], &mut runtimes[idx], f32::MAX / 4.0);
                    }
                } else if runtimes[idx].unconscious_timer > 0.0 {
                    runtimes[idx].unconscious_timer = 0.0;
                    runtimes[idx].knocked_timer = runtimes[idx].knocked_timer.min(0.6);
                    rpg.script_locals.remove(&(r, crate::combat::UNCONSCIOUS_SLOT));
                }
            }
        }
        out.open_state_changes.extend(rep.open_state_requests);
        out.spawn_requests.extend(rep.spawned_objects);
        if rep.open_teammate_container.is_some() {
            out.open_teammate_container = rep.open_teammate_container;
        }
        if rep.open_caravan_menu.is_some() {
            out.open_caravan_menu = rep.open_caravan_menu;
        }
        if rep.open_casino_game.is_some() {
            out.open_casino_menu = rep.open_casino_game;
        } else if let Some(cid) = rep.open_casino_menu {
            out.open_casino_menu = Some((cid, 0));
        }
        if rep.open_repair_menu {
            out.open_repair_menu = true;
        }
        if rep.open_barber_menu {
            out.open_barber_menu = true;
        }
        if rep.open_plastic_surgeon_menu {
            out.open_plastic_surgeon_menu = true;
        }
        out.warning_messages.extend(rep.warning_messages);
        for (target_ref, spell_id) in rep.cast_script_effects {
            let base_id = scene
                .actors
                .iter()
                .find(|a| a.form_id == target_ref)
                .map(|a| a.base_id)
                .unwrap_or(if target_ref == PLAYER_REF_ID {
                    0x0000_0007
                } else {
                    target_ref
                });
            let _ = self.enqueue_script_effects_for_form(target_ref, base_id, spell_id, esm, rpg);
        }
        for req in rep.say_requests {
            if !self.enqueue_script_talking_activator(
                &req, scene, esm, rpg, radiant, runtimes, player_pos, hour, out,
            ) && !self.enqueue_script_player_conversation(
                &req, scene, esm, rpg, runtimes, out,
            ) {
                self.enqueue_say_request(req, scene, esm, rpg);
            }
        }
        for delta in rep.reputation_changes {
            let banner = build_reputation_banner(esm, &delta);
            out.reputation_banners.push(banner);
        }
        for mut req in rep.sounds {
            if req.is_3d && req.pos.is_none() {
                if let Some(rid) = req.emitter_ref_id {
                    req.pos = resolve_ref_world_pos(rid, scene, runtimes, esm, player_pos);
                }
            }
            out.sounds.push(req);
        }
        out.toasts.extend(rep.messages);

        // Dispatch script-triggered `Activate`, `EnterTrigger`, item lifecycle (`OnAdd`/`OnEquip`/
        // `OnUnequip`/`OnDrop`), and `OnDestructionStageChange` calls with bounded recursion!
        if self.activate_recursion_depth < 3 {
            self.activate_recursion_depth += 1;
            for (target_ref, activator_ref, scripted) in rep.activate_requests {
                // A bare ref.Activate from a later quest tick requests the
                // native portal action. Repeating OnActivate would restart the
                // timer. Only the explicit scripted form calls that block.
                let mut portals = scene.doors.iter().filter(|d| d.form_id == target_ref);
                if let Some(door) = portals.next() {
                    if activator_ref != PLAYER_REF_ID || portals.next().is_some()
                        || door.dest_target.is_none() || door.dest_door_ref_id == 0
                        || !rpg.is_ref_enabled(esm, target_ref) || rpg.destroyed_refs.contains(&target_ref)
                    {
                        continue;
                    }
                    if scripted {
                        let Some(base) = door.activation_base(esm) else { continue };
                        let sub = self.on_activate(target_ref, base, activator_ref, scene, esm,
                            rpg, radiant, runtimes, player_pos, hour);
                        let consumed = sub.activation_consumed;
                        out.merge(sub);
                        if consumed { continue; }
                    }
                    if out.player_teleport.is_none() {
                        self.pending_player_door.get_or_insert((target_ref, door.dest_door_ref_id));
                    }
                    continue;
                }
                let terminal = scene.terminals.iter().find(|t| t.form_id == target_ref);
                if let Some(term) = terminal {
                    if !rpg.is_ref_enabled(esm, target_ref) || rpg.destroyed_refs.contains(&target_ref) {
                        continue;
                    }
                    let mut consumed = false;
                    if scripted {
                        let sub = self.on_activate(target_ref, term.base_id, activator_ref, scene, esm,
                            rpg, radiant, runtimes, player_pos, hour);
                        consumed = sub.activation_consumed;
                        out.merge(sub);
                    }
                    if !consumed && activator_ref == PLAYER_REF_ID {
                        self.pending_terminal = Some(target_ref);
                    }
                    continue;
                }
                let device = scene.activators.iter().find(|a| a.form_id == target_ref);
                if let Some(tact) = device.filter(|a| esm.talking_activators.contains_key(&a.base_id)) {
                    if !rpg.is_ref_enabled(esm, target_ref) || rpg.destroyed_refs.contains(&target_ref) {
                        continue;
                    }
                    // Activate <actor> defaults to the native action. Only an explicit
                    // nonzero second argument dispatches the target's OnActivate.
                    if scripted {
                        out.merge(self.on_activate(target_ref, tact.base_id, activator_ref, scene, esm,
                            rpg, radiant, runtimes, player_pos, hour));
                    } else {
                        rpg.record_item_use(activator_ref, tact.base_id, true);
                        self.queue_talking_activator(target_ref, tact.base_id, activator_ref, esm, rpg);
                    }
                    continue;
                }
                // A bare Activate requests the native action. Only Activate actor 1
                // may dispatch OnActivate on an initially hidden script target. Do
                // not bypass parent control, destruction or a runtime Disable.
                if let Some(act) = device.filter(|a| {
                    esm.base_objects.get(&a.base_id).is_some_and(|b| &b.sig == b"ACTI")
                }) {
                    let enabled = rpg.is_ref_enabled(esm, target_ref);
                    let dormant = esm.initially_disabled_refs.contains(&target_ref)
                        && !esm.enable_parents.contains_key(&target_ref)
                        && !rpg.disabled_refs.contains(&target_ref);
                    if rpg.destroyed_refs.contains(&target_ref) || (!enabled && !(scripted && dormant)) {
                        Self::cancel_activator_use(rpg, activator_ref, None);
                        continue;
                    }
                    if scripted {
                        out.merge(self.dispatch_activation(target_ref, act.base_id, activator_ref,
                            scene, esm, rpg, radiant, runtimes, player_pos, hour));
                    } else {
                        self.record_activation(target_ref, act.base_id, activator_ref, scene, esm, rpg, runtimes);
                        Self::activation_idle(target_ref, activator_ref, scene, esm, rpg, runtimes, out);
                    }
                    continue;
                }
                // Packs predating TACT placement have only the named REFR marker.
                // A binding and the native Activate request are sufficient for a
                // remote call. Never infer an absent object's script or base ID.
                if device.is_none() && !scripted && activator_ref == PLAYER_REF_ID
                    && rpg.talking_activator_actor(target_ref).is_some()
                    && scene.markers.iter().any(|m| m.form_id == target_ref)
                {
                    self.pending_talking_activator = Some(target_ref);
                    continue;
                }
                let base_id = device.map(|a| a.base_id)
                    .or_else(|| {
                        scene
                            .triggers
                            .iter()
                            .find(|t| t.form_id == target_ref)
                            .map(|t| t.base_id)
                    })
                    .or_else(|| {
                        scene
                            .actors
                            .iter()
                            .find(|a| a.form_id == target_ref)
                            .map(|a| a.base_id)
                    })
                    .unwrap_or(0);
                if base_id != 0 {
                    let sub = self.on_activate(
                        target_ref,
                        base_id,
                        activator_ref,
                        scene,
                        esm,
                        rpg,
                        radiant,
                        runtimes,
                        player_pos,
                        hour,
                    );
                    out.merge(sub);
                }
            }
            for (trig_ref, actor_ref) in rep.enter_triggers {
                if let Some(tv) = scene.triggers.iter().find(|t| t.form_id == trig_ref) {
                    self.dispatch_trigger_block(
                        tv,
                        BLOCK_ON_TRIGGER_ENTER,
                        actor_ref,
                        None,
                        scene,
                        esm,
                        rpg,
                        radiant,
                        runtimes,
                        player_pos,
                        hour,
                        0.0,
                        out,
                    );
                }
            }
            for (container_ref, item_base_id) in rep.added_items {
                let sub = self.on_item_add(
                    item_base_id,
                    container_ref,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
            }
            for (actor_ref, item_base_id) in rep.equipped_items {
                let sub = self.on_item_equip(
                    item_base_id,
                    actor_ref,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
            }
            for (actor_ref, item_base_id) in rep.unequipped_items {
                let sub = self.on_item_unequip(
                    item_base_id,
                    actor_ref,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
            }
            for (actor_ref, item_base_id) in rep.dropped_items {
                let sub = self.on_item_drop(
                    item_base_id,
                    actor_ref,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
            }
            for (ref_id, base_id, new_stage) in rep.destruction_stage_changes {
                let sub = self.on_destruction_stage_change(
                    ref_id,
                    base_id,
                    new_stage,
                    scene,
                    esm,
                    rpg,
                    radiant,
                    runtimes,
                    player_pos,
                    hour,
                );
                out.merge(sub);
            }
            self.activate_recursion_depth -= 1;
        }
    }
}

/// Resolve a `Say` / `SayTo` / `StartConversation` request against real `EsmIndex::dialogue()`,
/// honoring authentic Bethesda `SayOnce` (`rpg.said_infos`) and full `CTDA` conditions!
fn resolve_scene_line(
    req: &SayRequest,
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &RpgState,
) -> Option<ActiveSceneLine> {
    let dlg = esm.dialogue();
    let topic_infos = dlg.topic_infos.get(&req.topic_id)?;
    if topic_infos.is_empty() {
        return None;
    }

    let (speaker_base_id, speaker_race_id, speaker_name, is_creature) = scene
        .actors
        .iter()
        .find(|a| a.form_id == req.speaker_ref_id)
        .map(|a| (a.base_id, a.race_id, a.name.clone(), a.is_creature))
        .or_else(|| {
            scene
                .activators
                .iter()
                .find(|a| a.form_id == req.speaker_ref_id && esm.talking_activators.contains_key(&a.base_id))
                .map(|a| (a.base_id, None, a.name.clone(), false))
        })
        .unwrap_or_else(|| {
            if let Some(n) = esm.npcs.get(&req.speaker_ref_id) {
                (n.form_id, n.race_id, n.full_name.clone(), false)
            } else {
                (
                    req.speaker_ref_id,
                    None,
                    format!("NPC 0x{:08x}", req.speaker_ref_id),
                    false,
                )
            }
        });

    let mut cond_ctx = rpg.build_condition_context_for_actor(
        esm,
        speaker_base_id,
        speaker_race_id,
        is_creature,
        scene.cell_form_id,
    );
    cond_ctx.speaker_ref_id = req.speaker_ref_id;
    if let Some(tact) = esm.talking_activators.get(&speaker_base_id) {
        cond_ctx.speaker_voice_type_id = tact.voice_type_id;
    }
    if let Some(tid) = req.target_ref_id {
        cond_ctx.target_ref_id = tid;
        if tid == PLAYER_REF_ID {
            cond_ctx.target_base_id = 0x0000_0007;
        } else if let Some(ta) = scene.actors.iter().find(|a| a.form_id == tid) {
            cond_ctx.target_base_id = ta.base_id;
        } else {
            cond_ctx.target_base_id = tid;
        }
    }

    // Authentic Bethesda `Say`/`SayTo` resolution: iterate `topic_infos` in ESM order,
    // skipping `SayOnce` lines already spoken, verifying speaker match & `CTDA` conditions.
    let info = topic_infos
        .iter()
        .map(|&idx| &dlg.infos[idx])
        .find(|i| {
            if i.responses.is_empty() {
                return false;
            }
            if i.is_say_once() && rpg.said_infos.contains(&i.form_id) {
                return false;
            }
            i.allows_speaker(speaker_base_id) && i.conditions_pass(&cond_ctx, esm)
        })?;

    // Preserve record order and non-contiguous response numbers. A stage direction may
    // have no visible subtitle and still have a recording.
    let mut responses = info.responses.iter().enumerate().map(|(i, raw)| {
        let number = info
            .response_numbers
            .get(i)
            .copied()
            .filter(|&n| n > 0)
            .unwrap_or((i + 1).min(255) as u8);
        (
            number,
            openbryo_formats::esm::strip_dialogue_stage_tags(raw),
        )
    });
    let (response_num, text) = responses.next()?;
    let quest_edid = esm
        .quests
        .get(&info.quest_id)
        .map(|q| q.edid.clone())
        .unwrap_or_default();
    let voice_type = esm
        .resolve_actor_voice_type(speaker_base_id, is_creature)
        .map(|s| s.to_string());
    let duration_secs = subtitle_duration(&text);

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
        remaining_responses: responses.collect(),
        duration_secs,
        elapsed_secs: 0.0,
        begin_scripts: info.result_scripts.clone(),
        end_scripts: info.end_scripts.clone(),
        is_say_once: info.is_say_once(),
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
    use crate::actors::ActorInstance;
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
            has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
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
        const REF_JOE_COBB_SALOON: u32 = 0x0010_4C68;
        const REF_TRUDY_SALOON: u32 = 0x0010_4C6D;
        const REF_JOE_COBB_TRIGGER: u32 = 0x0010_521E;
        const DIAL_JOE_COBB_INTRO: u32 = 0x0010_4DE7;
        const DIAL_TRUDY_TO_JOE: u32 = 0x0010_5216;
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
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["Look Trudy, hand over Ringo and nobody gets hurt.".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: Vec::new(),
            linked_topics: vec![DIAL_TRUDY_TO_JOE],
            follow_up_infos: Vec::new(),
            add_topics: Vec::new(),
            speaker_id: Some(0x0010_4C67),
            result_scripts: Vec::new(),
            end_scripts: Vec::new(),
        });
        dlg.infos.push(DialogueInfo {
            form_id: 0x0010_5218,
            dial_id: DIAL_TRUDY_TO_JOE,
            quest_id: 0,
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["Get out of my saloon, Joe Cobb!".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: Vec::new(),
            linked_topics: Vec::new(),
            follow_up_infos: Vec::new(),
            add_topics: Vec::new(),
            speaker_id: Some(0x0010_4C6C),
            result_scripts: Vec::new(),
            end_scripts: Vec::new(),
        });
        // Exercise a second response before the linked topic, with a gap in TRDT IDs.
        dlg.infos[0].responses.push("Second response".into());
        dlg.infos[0].response_numbers.push(4);
        for (number, kind) in [(1, 1), (4, 6)] {
            dlg.emotions.insert((dlg.infos[0].form_id, number), openbryo_formats::esm::DialogueEmotion {
                kind, value: 65, use_animation: true,
            });
        }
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
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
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
        let mut delivered = DirectorTickOutput::default();
        assert!(delivered.merge_cell_entry(enter_out).is_none());
        let enter_out = delivered;
        assert_eq!(enter_out.triggers_fired, 1);
        assert_eq!(enter_out.speech_starts.len(), 1);
        assert_eq!(enter_out.speech_starts[0].speaker_name, "Joe Cobb");
        assert!(dir.is_talking(REF_JOE_COBB_SALOON));
        assert!(!dir.is_talking(REF_TRUDY_SALOON));

        // Advancing time past Joe Cobb's line automatically chains via `TCLT` to Trudy's reply!
        let emotion = |rpg: &RpgState, expected| {
            use openbryo_formats::esm::{eval_condition_with_esm, Condition, CTDA_GET_DIALOGUE_EMOTION};
            let mut ctx = rpg.build_condition_context(0, None, false, scene.cell_form_id);
            ctx.speaker_ref_id = REF_JOE_COBB_SALOON;
            let c = Condition { operator: 0, comp_val: expected, func_id: CTDA_GET_DIALOGUE_EMOTION,
                param1: 0, param2: 0, run_on: 0, reference: 0 };
            eval_condition_with_esm(&c, &ctx, &esm)
        };
        assert_eq!(emotion(&rpg, 1.0), Some(true));
        assert_eq!(enter_out.speech_starts[0].response_num, 1);
        assert!(!enter_out.speech_starts[0].text.contains("Second response"));
        let mut responses = Vec::new();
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
            for event in &step_out.speech_starts {
                responses.push((event.speaker_ref_id, event.response_num));
                if event.response_num == 4 {
                    assert_eq!(event.text, "Second response");
                    assert_eq!(emotion(&rpg, 6.0), Some(true));
                    assert_eq!(emotion(&rpg, 1.0), Some(false));
                    assert_eq!(dir.total_scenes_played, 1);
                    dir.sync_speech_audio(event.info_form_id, 4, 0.6);
                    assert_eq!(dir.current_scene_line.as_ref().unwrap().duration_secs, 0.6);
                }
            }
            if step_out.speech_starts.iter().any(|s| s.speaker_name == "Trudy") {
                assert_eq!(emotion(&rpg, 6.0), None);
                trudy_spoke = true;
            }
        }
        assert!(trudy_spoke, "Trudy must automatically reply to Joe Cobb via TCLT");
        assert_eq!(responses, [(REF_JOE_COBB_SALOON, 4), (REF_TRUDY_SALOON, 1)]);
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
                acbs_flags: 0,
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
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        let mut esm = EsmIndex::from_parts(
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
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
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

        // Observe real runtime damage before the existing OnHit block. The compiled
        // body part is deliberately distinct from the compact limb index.
        use crate::layer3::Limb;
        use openbryo_formats::esm::{BodyPartEntry, BptdRecord};
        let victim = scene.actors[0].form_id;
        esm.body_part_datas.insert(
            123,
            BptdRecord {
                form_id: 123,
                edid: "DefaultBodyPartData".into(),
                model: None,
                ragdoll_id: None,
                parts: vec![BodyPartEntry { actor_value: 29, part_type: 7, ..Default::default() }],
            },
        );
        dir.first_person = Some(false);
        rpg.player_teammates.insert(victim);
        rpg.discovered_map_markers.insert(77);
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &runtimes, Vec3::ZERO, false);
        let previous = rpg.world_snapshot.clone();
        assert_eq!(previous.condition_frame().unwrap().first_person, Some(false));
        assert_eq!(previous.condition_frame().unwrap().map_markers[&77], 2);
        runtimes[0].limb_conditions[Limb::LeftLeg.index()] -= 5.0;
        runtimes[0].hp = 50.0;
        let shot = crate::gameplay::VatsShotEvent {
            weapon: None,
            action: None,
            actor_idx: 0,
            hit_point: runtimes[0].pos,
            actor_name: String::new(),
            part: crate::gameplay::VatsBodyPart::Legs,
            hit: true,
            crit: false,
            damage: 50.0,
            crippled_legs: true,
            killed: false,
            xp_awarded: 0,
            level_up_toast: None,
            quest_toast: None,
            dismemberment: Default::default(),
        };
        dir.set_vats_shot(&mut rpg, Some(&shot), &runtimes, Vec3::ZERO);
        let vats = rpg.world_snapshot.condition_frame().unwrap().vats.unwrap();
        assert_eq!((vats.weapon, vats.action), (None, None));
        assert_eq!(vats.target_part_av, Some(29));
        assert_eq!(vats.crippled, Some(false));
        assert_eq!(vats.fatal, Some(false));
        dir.set_vats_shot(&mut rpg, None, &runtimes, Vec3::ZERO);
        assert!(rpg.world_snapshot.condition_frame().unwrap().vats.is_none());

        // OnActivate, OnHit, OnDeath
        let activation = dir.on_activate(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(activation.activation_consumed);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 2)), Some(&2.0));
        // Explicit self-Activate permits the default interaction exactly once.
        let mut pass = make_block(BLOCK_ON_ACTIVATE, 2, b'2');
        let body_len = (pass.len() - 10 + 4) as u32;
        pass[6..10].copy_from_slice(&body_len.to_le_bytes());
        let at = pass.len() - 4;
        pass.splice(at..at, [crate::script::FN_ACTIVATE.to_le_bytes(), [0, 0]].concat());
        let original = std::mem::replace(&mut esm.scripts.get_mut(&0x0099_0001).unwrap().bytecode, pass);
        let allowed = dir.on_activate(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, &scene, &esm,
            &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(!allowed.activation_consumed);
        assert_eq!(allowed.blocks_executed, 1);
        esm.scripts.get_mut(&0x0099_0001).unwrap().bytecode = original;
        let _ = dir.on_hit(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, None, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 3)), Some(&3.0));
        let current = &rpg.world_snapshot.condition_frame().unwrap().actors[&victim];
        assert_eq!(current.hit_location, Some(7));
        assert_eq!(current.friend_hits, 1);
        assert_eq!(previous.condition_frame().unwrap().actors[&victim].hit_location, Some(-1));
        assert_eq!(rpg.world_snapshot.actors[&victim].health_percentage(), Some(0.5));
        rpg.script_locals.insert((victim, 0xFF24), 1.0);
        dir.on_hit_with_limb(
            victim,
            scene.actors[0].base_id,
            PLAYER_REF_ID,
            None,
            Some(Limb::LeftLeg),
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        let current = &rpg.world_snapshot.condition_frame().unwrap().actors[&victim];
        assert_eq!((current.hit_location, current.friend_hits), (Some(7), 0));
        std::sync::Arc::make_mut(&mut rpg.world_snapshot).actors.get_mut(&victim).unwrap().current_package =
            123;
        dir.on_package_lifecycle(
            victim,
            scene.actors[0].base_id,
            123,
            PackageLifecycleKind::Done,
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        let activity = rpg.world_snapshot.condition_frame().unwrap().actors.get(&victim);
        assert_eq!(rpg.world_snapshot.actors[&victim].ai_procedure(false, activity), Some(17));
        let _ = dir.on_death(0x0099_0020, 0x0099_0010, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals.get(&(0x0099_0020, 4)), Some(&4.0));
    }

    #[test]
    fn new_game_start_location_comes_from_opening_quest_moveto_marker() {
        use openbryo_formats::esm::{CellMeta, DoorOwner, QuestRecord, QuestStage};

        let mut esm = EsmIndex::from_parts(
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
        );
        // No opening quest -> no data-derived start.
        assert_eq!(ScriptDirector::new_game_start_location(&esm), None);

        const MARKER: u32 = 0x0030_0001;
        esm.interior_cells.push(CellMeta {
            form_id: 0x0030_0100,
            edid: "SyntheticStartRoom".into(),
            full_name: "Start Room".into(),
            is_interior: true,
            flags: 1,
            water_height: None,
            grid: None,
            lighting: None,
            world_form_id: None,
            child_grup: None,
            overlay_child_grups: Vec::new(),
            owner_id: None,
            owner_rank: None,
            music_type_id: None,
            lighting_template_id: None,
            inherit_flags: 0,
            water_id: None,
            region_ids: Vec::new(),
            image_space_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            ref_count: 0,
        });
        esm.door_owners.insert(MARKER, DoorOwner::Interior { cell_idx: 0 });
        esm.persistent_positions.insert(MARKER, [120.0, -64.0, 8.0]);

        // Stage 0: `player.MoveTo <marker>` (OP_REF ref[1]=PlayerRef, then MoveTo ref[2]).
        let mut scda = Vec::new();
        scda.extend_from_slice(&0x001Cu16.to_le_bytes());
        scda.extend_from_slice(&1u16.to_le_bytes());
        scda.extend_from_slice(&crate::script::FN_MOVE_TO.to_le_bytes());
        scda.extend_from_slice(&5u16.to_le_bytes());
        scda.extend_from_slice(&1u16.to_le_bytes());
        scda.push(b'r');
        scda.extend_from_slice(&2u16.to_le_bytes());
        esm.quests.insert(
            0x0030_0009,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0030_0009,
                edid: "VCG00".into(),
                full_name: String::new(),
                flags: 0,
                priority: 90,
                script_id: None,
                stages: vec![QuestStage {
                    index: 0,
                    entries: vec![openbryo_formats::esm::QuestStageEntry {
                        result_scripts: vec![openbryo_formats::esm::CompiledScript {
                            bytecode: scda,
                            refs: vec![PLAYER_REF_ID, MARKER],
                        }],
                        ..Default::default()
                    }],
                }],
                objectives: Vec::new(),
            },
        );

        let start = ScriptDirector::new_game_start_location(&esm).expect("start from MoveTo marker");
        assert_eq!(start.cell_spec, "SyntheticStartRoom");
        assert!(start.world_edid.is_empty());
        assert_eq!(start.marker_ref, MARKER);
        assert_eq!(start.marker_pos, Vec3::new(120.0, -64.0, 8.0));
    }

    #[test]
    fn imad_state_animatable_and_static_compositing_plus_start_new_game_vcg00() {
        use openbryo_formats::esm::{
            ImadColorKey, ImadFloatKey, ImadRecord, QuestRecord, QuestStage,
        };

        let mut esm = EsmIndex::from_parts(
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
        );
        esm.imads.insert(
            0x0020_0001,
            ImadRecord {
                form_id: 0x0020_0001,
                edid: "FadeInFromBlack2sISFX".into(),
                animatable: true,
                duration: 2.0,
                fade_keys: vec![
                    ImadColorKey { time: 0.0, rgba: [0.0, 0.0, 0.0, 1.0] },
                    ImadColorKey { time: 1.0, rgba: [0.0, 0.0, 0.0, 0.0] },
                ],
                tint_keys: vec![
                    ImadColorKey { time: 0.0, rgba: [0.8, 0.6, 0.3, 0.4] },
                    ImadColorKey { time: 1.0, rgba: [0.8, 0.6, 0.3, 0.0] },
                ],
                blur_keys: vec![
                    ImadFloatKey { time: 0.0, value: 4.0 },
                    ImadFloatKey { time: 1.0, value: 0.0 },
                ],
                wobble_keys: Vec::new(),
                radial_keys: vec![
                    ImadFloatKey { time: 0.0, value: 0.4 },
                    ImadFloatKey { time: 1.0, value: 0.0 },
                ],
                is_blackout: false,
            },
        );
        esm.quests.insert(
            0x0020_0010,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0020_0010,
                edid: "VCG01".into(),
                full_name: "Opening Quest".into(),
                flags: 0x01, // Start Game Enabled
                priority: 80,
                script_id: None,
                stages: Vec::new(),
                objectives: Vec::new(),
            },
        );
        // VCG00 Stage 0 applies FadeInFromBlack2sISFX (`0x1191 ref[1]`)!
        let mut stage0_scda = Vec::new();
        stage0_scda.extend_from_slice(&crate::script::FN_APPLY_IMAGESPACE_MODIFIER.to_le_bytes());
        stage0_scda.extend_from_slice(&5u16.to_le_bytes());
        stage0_scda.extend_from_slice(&1u16.to_le_bytes());
        stage0_scda.push(b'r');
        stage0_scda.extend_from_slice(&1u16.to_le_bytes());
        esm.quests.insert(
            0x0020_0009,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0020_0009,
                edid: "VCG00".into(),
                full_name: String::new(),
                flags: 0,
                priority: 90,
                script_id: None,
                stages: vec![QuestStage {
                    index: 0,
                    entries: vec![openbryo_formats::esm::QuestStageEntry {
                        result_scripts: vec![openbryo_formats::esm::CompiledScript {
                            bytecode: stage0_scda,
                            refs: vec![0x0020_0001],
                        }],
                        ..Default::default()
                    }],
                }],
                objectives: Vec::new(),
            },
        );

        let scene = Scene {
            name: "Clinic".into(),
            display_name: "Clinic".into(),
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
            doors: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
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
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let mut rpg = RpgState::new_game(&esm);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = Vec::new();
        let mut dir = ScriptDirector::new();

        let _ = dir.start_new_game(&scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 9.0);
        // Start-game-enabled VCG01 registered automatically, and VCG00 Stage 0 applied IMAD!
        assert!(rpg.quests.iter().any(|q| q.quest_id == 0x0020_0010));
        assert_eq!(dir.imad_state.active_ids(), vec![0x0020_0001]);

        let c0 = dir.sample_imad(&esm);
        assert!((c0.fade_rgba[3] - 1.0).abs() < 1e-3);
        assert!(c0.blur_strength > 0.7);

        // Step 1.0s (halfway): fade should interpolate cleanly to ~0.5
        dir.imad_state.step(1.0, &esm);
        let c1 = dir.sample_imad(&esm);
        assert!((c1.fade_rgba[3] - 0.5).abs() < 0.05);

        // Step past 2.0s duration: animatable IMAD expires cleanly!
        dir.imad_state.step(1.25, &esm);
        assert!(dir.imad_state.active_ids().is_empty());
    }

    #[test]
    fn phase2_all_ten_begin_lifecycle_blocks() {
        use openbryo_formats::esm::{BaseObject, MagicEffectRecord, QuestRecord, ScriptRecord};
        use crate::radiant::PackageLifecycleKind;
        use crate::script::{
            BLOCK_ON_ADD, BLOCK_ON_COMBAT_END, BLOCK_ON_DESTRUCTION_STAGE_CHANGE, BLOCK_ON_DROP,
            BLOCK_ON_EQUIP, BLOCK_ON_PACKAGE_DONE, BLOCK_ON_PACKAGE_END, BLOCK_ON_PACKAGE_START,
            BLOCK_ON_UNEQUIP, BLOCK_SCRIPT_EFFECT_FINISH, BLOCK_SCRIPT_EFFECT_START,
            BLOCK_SCRIPT_EFFECT_UPDATE, FN_SET_STAGE,
        };

        // Helper: build a compiled `SCDA` script containing one `Begin <block_type>` block
        // that calls `SetStage ref#1 <stage>`!
        let make_block_script = |form_id: u32, block_type: u16, quest_id: u32, stage: i32| {
            let mut body = Vec::new();
            body.extend_from_slice(&FN_SET_STAGE.to_le_bytes());
            body.extend_from_slice(&10u16.to_le_bytes()); // arg_len
            body.extend_from_slice(&2u16.to_le_bytes()); // num_args
            body.push(b'r');
            body.extend_from_slice(&1u16.to_le_bytes()); // ref#1 = quest_id
            body.push(b'n');
            body.extend_from_slice(&stage.to_le_bytes());
            body.extend_from_slice(&0x0011u16.to_le_bytes()); // OP_END
            body.extend_from_slice(&0u16.to_le_bytes());

            let mut bc = Vec::new();
            bc.extend_from_slice(&0x001Du16.to_le_bytes()); // OP_SCRIPT_NAME
            bc.extend_from_slice(&0u16.to_le_bytes());
            bc.extend_from_slice(&0x0010u16.to_le_bytes()); // OP_BEGIN
            bc.extend_from_slice(&6u16.to_le_bytes()); // hdr_len = 6 (no param)
            bc.extend_from_slice(&block_type.to_le_bytes());
            bc.extend_from_slice(&(body.len() as u32).to_le_bytes());
            bc.extend_from_slice(&body);

            ScriptRecord {
                form_id,
                edid: format!("TestBlock_{block_type:04x}"),
                script_type: 0,
                ref_count: 1,
                compiled_size: bc.len() as u32,
                var_count: 0,
                bytecode: bc,
                refs: vec![quest_id],
                vars: Vec::new(),
            }
        };

        let mut esm = EsmIndex::from_parts(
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
        );
        let qid = 0x0030_0001;
        esm.quests.insert(
            qid,
            QuestRecord {
                conditions: Vec::new(),
                form_id: qid,
                edid: "LifecycleQuest".into(),
                full_name: "Lifecycle".into(),
                flags: 1,
                priority: 50,
                script_id: None,
                stages: Vec::new(),
                objectives: Vec::new(),
            },
        );

        let blocks: &[(u32, u32, u16, i32)] = &[
            (0x0030_0101, 0x0030_0201, BLOCK_ON_ADD, 10),
            (0x0030_0102, 0x0030_0202, BLOCK_ON_EQUIP, 20),
            (0x0030_0103, 0x0030_0203, BLOCK_ON_UNEQUIP, 30),
            (0x0030_0104, 0x0030_0204, BLOCK_ON_DROP, 40),
            (0x0030_0105, 0x0030_0205, BLOCK_ON_COMBAT_END, 50),
            (0x0030_0106, 0x0030_0206, BLOCK_ON_PACKAGE_START, 60),
            (0x0030_0107, 0x0030_0207, BLOCK_ON_PACKAGE_DONE, 70),
            (0x0030_0108, 0x0030_0208, BLOCK_ON_PACKAGE_END, 80),
            (0x0030_0109, 0x0030_0209, BLOCK_ON_DESTRUCTION_STAGE_CHANGE, 90),
            (0x0030_010a, 0x0030_020a, crate::script::BLOCK_ON_HIT_WITH, 95),
        ];
        for &(obj_id, sc_id, bt, st) in blocks {
            esm.scripts.insert(sc_id, make_block_script(sc_id, bt, qid, st));
            esm.base_objects.insert(
                obj_id,
                BaseObject {
                    form_id: obj_id,
                    sig: *b"MISC",
                    edid: format!("Obj_{st}"),
                    full_name: format!("Obj {st}"),
                    desc: String::new(),
                    model: None,
                    alt_textures: Vec::new(),
                    open_sound_id: None,
                    close_sound_id: None,
                    script_id: Some(sc_id),
                    furn_marker_flags: 0,
                },
            );
        }

        // Scripted MGEF containing Start + Update + Finish blocks
        let mgef_blocks: &[(u32, u32, u16, i32)] = &[
            (0x0030_0301, 0x0030_0401, BLOCK_SCRIPT_EFFECT_START, 100),
            (0x0030_0302, 0x0030_0402, BLOCK_SCRIPT_EFFECT_UPDATE, 110),
            (0x0030_0303, 0x0030_0403, BLOCK_SCRIPT_EFFECT_FINISH, 120),
        ];
        for &(mid, sc_id, bt, st) in mgef_blocks {
            esm.scripts.insert(sc_id, make_block_script(sc_id, bt, qid, st));
            esm.magic_effects.insert(
                mid,
                MagicEffectRecord {
                    form_id: mid,
                    edid: format!("Mgef_{st}"),
                    full_name: format!("Mgef {st}"),
                    flags: 0,
                    base_cost: 0.0,
                    associated_item: sc_id,
                    archetype: 1,
                    actor_value: -1,
                    script_id: Some(sc_id),
                },
            );
        }

        let mut scene = Scene {
            name: "TestCell".into(),
            display_name: "TestCell".into(),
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
            doors: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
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
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let mut rpg = RpgState::new_game(&esm);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = Vec::new();
        let mut dir = ScriptDirector::new();

        let _ = dir.on_item_add(0x0030_0101, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 10);
        let _ = dir.on_item_equip(0x0030_0102, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 20);
        let _ = dir.on_item_unequip(0x0030_0103, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 30);
        let _ = dir.on_item_drop(0x0030_0104, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 40);
        let _ = dir.on_combat_end(0x0030_0105, 0x0030_0105, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 50);
        let _ = dir.on_package_lifecycle(0x0030_0106, 0x0030_0106, 0, PackageLifecycleKind::Start, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 60);
        let _ = dir.on_package_lifecycle(0x0030_0107, 0x0030_0107, 0, PackageLifecycleKind::Done, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 70);
        let _ = dir.on_package_lifecycle(0x0030_0108, 0x0030_0108, 0, PackageLifecycleKind::End, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 80);
        esm.destruction.insert(0x0030_0109, openbryo_formats::esm::DestructionProfile {
            health: 100, flags: 0, stages: vec![openbryo_formats::esm::DestructionStage {
                flags: openbryo_formats::esm::DestructionStage::DESTROY, ..Default::default()
            }],
        });
        let _ = dir.on_destruction_damage(0x7F00_0010, 0x0030_0109, 100.0, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert_eq!(rpg.quest_stage(qid), 90);
        assert!(rpg.destroyed_refs.contains(&0x7F00_0010));

        // The reference differs from the base and only the latter owns a script.
        let prop = crate::scene::TargetBottleInstance {
            form_id: 0x7F00_0011,
            base_id: 0x0030_010a,
            name: "Obj 95".into(),
            pos: Vec3::new(4.0, 8.0, 12.0),
            aabb: openbryo_formats::math::Aabb::EMPTY,
            batches: Vec::new(),
        };
        let mut legacy = prop.clone();
        legacy.base_id = 0;
        assert_eq!(legacy.script_base(&esm), Some(prop.base_id));
        let mut duplicate = esm.base_objects[&prop.base_id].clone();
        duplicate.form_id += 1;
        esm.base_objects.insert(duplicate.form_id, duplicate);
        assert_eq!(legacy.script_base(&esm), None, "don't guess across ambiguous mods");
        assert_eq!(prop.script_base(&esm), Some(prop.base_id));
        scene.target_bottles.push(prop);
        for (weapon, expected) in [(None, 90), (Some(0x0030_3333), 95)] {
            dir.on_target_shattered(0x7F00_0011, PLAYER_REF_ID, weapon, &scene, &esm,
                &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
            assert_eq!(rpg.quest_stage(qid), expected);
        }

        // A filtered player combat block must ignore faction hostility and
        // actual NPC-on-NPC combat. Ending a fight retains the last opponent.
        let id = 0x0030_0205;
        let filtered = |kind, target, stage| {
            let mut script = make_block_script(id, kind, qid, stage);
            script.refs.push(target);
            script.bytecode[6..8].copy_from_slice(&11u16.to_le_bytes());
            script.bytecode.splice(14..14, [1, 0, b'r', 2, 0]);
            script
        };
        scene.actors.push(make_actor(900, 0x0030_0105, "Initiator", Vec3::ZERO));
        scene.actors.push(make_actor(901, 902, "Opponent", Vec3::X));
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut combat = ScriptDirector::new();
        let mut state = RpgState::new_game(&esm);
        let mut run = |esm: &EsmIndex, target: Option<u32>| {
            live[0].hostile = true;
            live[0].state = if target.is_some() { ActorAiState::Attack } else { ActorAiState::Idle };
            live[0].combat_target = target;
            let mut out = DirectorTickOutput::default();
            combat.step_combat_lifecycle(12.0, Vec3::ZERO, &scene, esm, &mut state,
                &mut ai, &mut live, &mut out);
            (out.blocks_executed, state.quest_stage(qid))
        };
        esm.scripts.insert(id, filtered(BLOCK_ON_START_COMBAT, PLAYER_REF_ID, 10));
        assert_eq!(run(&esm, None), (0, 0));
        assert_eq!(run(&esm, Some(901)), (0, 0));
        esm.scripts.insert(id, filtered(BLOCK_ON_COMBAT_END, 902, 20));
        assert_eq!(run(&esm, None), (1, 20));
        esm.scripts.insert(id, filtered(BLOCK_ON_START_COMBAT, PLAYER_REF_ID, 30));
        assert_eq!(run(&esm, Some(PLAYER_REF_ID)), (1, 30));
        assert_eq!(run(&esm, Some(PLAYER_REF_ID)), (0, 30));
        scene.actors.clear();

        // ScriptEffectStart -> Update -> Finish lifecycle!
        assert_eq!(dir.enqueue_script_effects_for_form(PLAYER_REF_ID, 7, 0x0030_0301, &esm, &mut rpg), 1);
        assert_eq!(dir.enqueue_script_effects_for_form(PLAYER_REF_ID, 7, 0x0030_0302, &esm, &mut rpg), 1);
        assert_eq!(dir.enqueue_script_effects_for_form(PLAYER_REF_ID, 7, 0x0030_0303, &esm, &mut rpg), 1);
        for _ in 0..8 {
            let _ = dir.step(0.20, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut radiant, &mut runtimes);
        }
        assert!(rpg.active_script_effects.is_empty());
        assert_eq!(rpg.quest_stage(qid), 120);
        for bt in [
            BLOCK_ON_ADD,
            BLOCK_ON_EQUIP,
            BLOCK_ON_UNEQUIP,
            BLOCK_ON_DROP,
            BLOCK_ON_COMBAT_END,
            BLOCK_ON_PACKAGE_START,
            BLOCK_ON_PACKAGE_END,
            BLOCK_SCRIPT_EFFECT_START,
            BLOCK_SCRIPT_EFFECT_UPDATE,
            BLOCK_SCRIPT_EFFECT_FINISH,
            BLOCK_ON_DESTRUCTION_STAGE_CHANGE,
        ] {
            assert!(
                dir.block_type_counts.get(&bt).copied().unwrap_or(0) >= 1,
                "Expected block type 0x{bt:04x} to fire!"
            );
        }
    }

    #[test]
    fn imad_compositing_is_deterministic_by_apply_order_and_skippable() {
        use openbryo_formats::esm::{ImadColorKey, ImadRecord};
        let mut esm = EsmIndex::from_parts(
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
        );
        let white_id = 0x000A_C03C;
        let black_id = 0x0002_6370;
        let fade_id = 0x0012_0E95;
        esm.imads.insert(
            white_id,
            ImadRecord {
                form_id: white_id,
                edid: "WhiteISFX".into(),
                animatable: false,
                duration: 0.0,
                fade_keys: vec![ImadColorKey {
                    time: 0.0,
                    rgba: [1.0, 1.0, 1.0, 1.0],
                }],
                tint_keys: Vec::new(),
                blur_keys: Vec::new(),
                wobble_keys: Vec::new(),
                radial_keys: Vec::new(),
                is_blackout: false,
            },
        );
        esm.imads.insert(
            black_id,
            ImadRecord {
                form_id: black_id,
                edid: "MQ08AllBlackedOutISFX".into(),
                animatable: false,
                duration: 0.0,
                fade_keys: Vec::new(),
                tint_keys: Vec::new(),
                blur_keys: Vec::new(),
                wobble_keys: Vec::new(),
                radial_keys: Vec::new(),
                is_blackout: true,
            },
        );
        esm.imads.insert(
            fade_id,
            ImadRecord {
                form_id: fade_id,
                edid: "VCG01FadeInFromBlackISFX".into(),
                animatable: true,
                duration: 7.0,
                fade_keys: vec![
                    ImadColorKey {
                        time: 0.0,
                        rgba: [1.0, 1.0, 1.0, 1.0],
                    },
                    ImadColorKey {
                        time: 1.0,
                        rgba: [1.0, 1.0, 1.0, 0.0],
                    },
                ],
                tint_keys: Vec::new(),
                blur_keys: Vec::new(),
                wobble_keys: Vec::new(),
                radial_keys: Vec::new(),
                is_blackout: false,
            },
        );

        let mut st = ImageSpaceModifierState::default();
        st.apply(white_id);
        st.apply(black_id);
        assert_eq!(st.active_ids(), vec![white_id, black_id]);
        assert!(st.has_static_opaque_imad(&esm));
        let c = st.composite(&esm);
        assert!(c.fade_rgba[0] < 0.01 && c.fade_rgba[3] > 0.99, "newer blackout must win over earlier white: {:?}", c.fade_rgba);

        // Re-applying white brings it to the top deterministically.
        st.apply(white_id);
        assert_eq!(st.active_ids(), vec![black_id, white_id]);
        let c2 = st.composite(&esm);
        assert!(c2.fade_rgba[0] > 0.99 && c2.fade_rgba[3] > 0.99);

        // Skipping animatable fades leaves static holds intact.
        st.apply(fade_id);
        assert!(st.has_animatable_fade(&esm, 0.5));
        assert!(st.skip_animatable_fades(&esm));
        assert!(!st.is_active(fade_id));
        assert!(st.has_static_opaque_imad(&esm));

        // Removing static holds clears has_static_opaque_imad.
        st.remove(white_id);
        st.remove(black_id);
        assert!(!st.has_static_opaque_imad(&esm));
    }

    fn empty_test_world() -> (EsmIndex, Scene) {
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
        );
        let scene = Scene {
            name: "Test".into(),
            display_name: "Test".into(),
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
            doors: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            building_footprints: Vec::new(),
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };
        (esm, scene)
    }

    fn test_terminal(id: u32) -> crate::scene::TerminalInstance {
        crate::scene::TerminalInstance {
            form_id: id, base_id: 0x2201, name: "Console".into(), edid: String::new(),
            pos: Vec3::new(7.0, 1.0, 3.0), aabb: Aabb::EMPTY, difficulty: 0,
            unlocked_by_default: true, linked_ref_id: Some(0x3201),
        }
    }

    fn statement(op: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = op.to_le_bytes().to_vec();
        bytes.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    fn event_block(event: u16, filter: &[u8], body: &[u8]) -> Vec<u8> {
        let mut header = event.to_le_bytes().to_vec();
        header.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        header.extend_from_slice(filter);
        [statement(0x10, &header), body.to_vec(), statement(0x11, &[])].concat()
    }

    fn assign_call(kind: u8, slot: u8, op: u16, args: &[u8]) -> Vec<u8> {
        let mut expression = vec![b' ', b'X'];
        expression.extend(statement(op, args));
        let mut payload = vec![kind, slot, 0, expression.len() as u8, 0];
        payload.extend(expression);
        statement(0x15, &payload)
    }

    #[test]
    fn destructive_geometry_needs_owner_and_live_triangles_for_impacts_and_timers() {
        use crate::layer3::ObjectHit;
        use crate::script::{FN_CLEAR_DESTRUCTION, FN_DAMAGE_OBJECT};
        use openbryo_formats::esm::{BaseObject, CellMeta, DestructionPlacement, DestructionProfile,
            DestructionStage, DestructionStatic, DoorOwner, FurnitureKind};
        let (mut esm, mut scene) = empty_test_world();
        esm.interior_cells.push(CellMeta {
            form_id: 1, edid: "Room".into(), full_name: String::new(), is_interior: true, flags: 1,
            water_height: None, grid: None, lighting: None, world_form_id: None, child_grup: None,
            overlay_child_grups: vec![], owner_id: None, owner_rank: None, music_type_id: None,
            lighting_template_id: None, inherit_flags: 0, water_id: None, region_ids: vec![],
            image_space_id: None, encounter_zone_id: None, acoustic_space_id: None, ref_count: 1,
        });
        esm.base_objects.insert(101, BaseObject {
            form_id: 101, sig: *b"MSTT", edid: String::new(), full_name: String::new(), desc: String::new(),
            model: Some("fixture.nif".into()), alt_textures: vec![], open_sound_id: None, close_sound_id: None,
            script_id: None, furn_marker_flags: 0,
        });
        esm.destruction.insert(101, DestructionProfile { health: 10, flags: 0, stages: vec![
            DestructionStage { health_percent: 90, self_damage_per_second: 2, ..Default::default() },
            DestructionStage { index: 1, flags: DestructionStage::DESTROY, ..Default::default() },
        ] });
        let row = DestructionStatic { base_id: 101, cell_id: 1 };
        esm.destruction_statics.insert(201, row);
        esm.destruction_refs.insert(202, DestructionPlacement { base_id: 101, linked_ref_id: None });
        esm.door_owners.insert(202, DoorOwner::Interior { cell_idx: 0 });
        let mut second = esm.interior_cells[0].clone();
        second.form_id = 2;
        esm.interior_cells.push(second);
        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut rpg = RpgState::default();
        let hit = |id, dir: &mut ScriptDirector, scene: &Scene, esm: &EsmIndex, rpg: &mut RpgState, ai: &mut RadiantAiState| {
            let event = ObjectHit { reference: id, attacker: PLAYER_REF_ID, damage: 1.0, weapon: None };
            dir.on_object_hit(event, scene, esm, rpg, ai, &mut [], Vec3::ZERO, 12.0)
        };
        let tick = |dir: &mut ScriptDirector, scene: &Scene, esm: &EsmIndex, rpg: &mut RpgState, ai: &mut RadiantAiState| {
            dir.step_destruction(0.25, 12.0, Vec3::ZERO, scene, esm, rpg, ai, &mut [], &mut DirectorTickOutput::default())
        };
        for id in [201, 202] {
            scene.markers.push(crate::scene::SceneMarker {
                form_id: id, edid: String::new(), pos: Vec3::ZERO, rot_z: 0.0, is_furniture: false,
                furniture_kind: FurnitureKind::Other, linked_ref_id: None, patrol_idle_secs: None, is_patrol_point: false,
            });
            hit(id, &mut dir, &scene, &esm, &mut rpg, &mut ai);
            assert!(!rpg.destruction_stages.contains_key(&id));
            scene.collider.add_triangle_tagged(Vec3::ZERO, Vec3::X, Vec3::Y, 0, id);
            for cell in [None, Some(2)] {
                scene.cell_form_id = cell;
                hit(id, &mut dir, &scene, &esm, &mut rpg, &mut ai);
                assert!(!rpg.destruction_stages.contains_key(&id));
            }
            scene.cell_form_id = Some(1);
            hit(id, &mut dir, &scene, &esm, &mut rpg, &mut ai);
            assert_eq!(rpg.destruction_stages[&id], (1.0, 1));
            scene.collider.set_ref_disabled(id, true);
            tick(&mut dir, &scene, &esm, &mut rpg, &mut ai);
            scene.collider.set_ref_disabled(id, false);
            scene.cell_form_id = Some(2);
            tick(&mut dir, &scene, &esm, &mut rpg, &mut ai);
            scene.cell_form_id = Some(1);
            let collider = std::mem::take(&mut scene.collider);
            tick(&mut dir, &scene, &esm, &mut rpg, &mut ai);
            assert_eq!(rpg.destruction_stages[&id], (1.0, 1));
            scene.collider = collider;
            tick(&mut dir, &scene, &esm, &mut rpg, &mut ai);
            assert_eq!(rpg.destruction_stages[&id], (1.5, 1));
        }
        let before = rpg.destruction_stages[&201];
        let ctx = ScriptContext { self_ref_id: 201, self_base_id: 101, ..Default::default() };
        for code in [statement(FN_DAMAGE_OBJECT, &[1,0,b'n',10,0,0,0]), statement(FN_CLEAR_DESTRUCTION, &[])] {
            ScriptVm::execute(&code, &[], &esm, &mut rpg, &ctx);
            assert_eq!(rpg.destruction_stages[&201], before);
        }
        esm.base_objects.get_mut(&101).unwrap().sig = *b"STAT";
        hit(201, &mut dir, &scene, &esm, &mut rpg, &mut ai);
        esm.base_objects.get_mut(&101).unwrap().sig = *b"MSTT";
        esm.base_objects.get_mut(&101).unwrap().script_id = Some(400);
        hit(201, &mut dir, &scene, &esm, &mut rpg, &mut ai);
        tick(&mut dir, &scene, &esm, &mut rpg, &mut ai);
        assert_eq!(rpg.destruction_stages[&201], before);
    }

    #[test]
    fn destruction_continues_across_multiple_burning_rows_after_a_destroy_cap() {
        use openbryo_formats::esm::{DestructionProfile, DestructionStage};
        let (mut esm, _) = empty_test_world();
        let mut rpg = RpgState::default();
        let rows = [(92, 0, 1), (65, 5, 1), (40, 1, 1), (0, 1, 0)];
        let stages = rows.into_iter().enumerate().map(|(index, (health_percent, flags, self_damage_per_second))| {
            DestructionStage { index: index as u8, health_percent, flags, self_damage_per_second, ..Default::default() }
        }).collect();
        esm.destruction.insert(101, DestructionProfile { health: 200, flags: 0, stages });
        let apply = |rpg: &mut RpgState, amount, internal| destruction::damage(&esm, rpg, 201, 101, amount, internal);
        assert_eq!(apply(&mut rpg, 200.0, false), Some(2));
        assert!(rpg.destroyed_refs.contains(&201));
        assert_eq!(apply(&mut rpg, 200.0, false), None);
        assert_eq!(rpg.destruction_stages[&201], (70.0, 2));
        assert_eq!(apply(&mut rpg, 50.0, true), Some(3));
        assert_eq!(apply(&mut rpg, 200.0, false), None);
        assert_eq!(rpg.destruction_stages[&201], (120.0, 3));
        assert_eq!(apply(&mut rpg, 80.0, true), Some(4));
        assert_eq!(apply(&mut rpg, 80.0, true), None);
        assert_eq!(rpg.destruction_stages[&201], (200.0, 4));
    }

    #[test]
    fn destruction_is_per_reference_and_skips_missing_inert_and_invalid_targets() {
        use crate::script::{FN_CLEAR_DESTRUCTION, FN_DAMAGE_OBJECT, FN_GET_DESTRUCTION_STAGE};
        use openbryo_formats::esm::{DestructionPlacement, DestructionProfile, DestructionStage};
        let (mut esm, mut scene) = empty_test_world();
        let mut rpg = RpgState::default();
        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let (id, base) = (301, 401);
        let mut terminal = test_terminal(id);
        terminal.base_id = base;
        let profile = DestructionProfile {
            health: 40, flags: 0, stages: vec![
                DestructionStage { health_percent: 75, damage_stage: 5, self_damage_per_second: 4, ..Default::default() },
                DestructionStage { index: 1, health_percent: 50, flags: DestructionStage::DISABLE, ..Default::default() },
            ],
        };
        let hit = |dir: &mut ScriptDirector, ai: &mut RadiantAiState, rpg: &mut RpgState, esm: &EsmIndex, amount| {
            dir.on_destruction_damage(id, base, amount, &scene, esm, rpg, ai, &mut [], Vec3::ZERO, 12.0)
        };
        hit(&mut dir, &mut ai, &mut rpg, &esm, 100.0);
        for invalid in [DestructionProfile { health: 0, ..profile.clone() },
            DestructionProfile { stages: vec![], ..profile.clone() }] {
            esm.destruction.insert(base, invalid);
            hit(&mut dir, &mut ai, &mut rpg, &esm, 100.0);
        }
        esm.destruction.insert(base, profile);
        for amount in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            hit(&mut dir, &mut ai, &mut rpg, &esm, amount);
        }
        esm.destruction_refs.insert(id, DestructionPlacement { base_id: base + 1, linked_ref_id: None });
        hit(&mut dir, &mut ai, &mut rpg, &esm, 100.0);
        assert!(rpg.destruction_stages.is_empty() && rpg.destroyed_refs.is_empty());
        esm.destruction_refs.get_mut(&id).unwrap().base_id = base;
        let ctx = ScriptContext { owner_id: id, self_ref_id: id, self_base_id: base, ..Default::default() };
        let observe = assign_call(b's', 2, FN_GET_DESTRUCTION_STAGE, &[]);
        ScriptVm::execute(&observe, &[], &esm, &mut rpg, &ctx);
        assert_eq!(rpg.script_locals[&(id, 2)], 0.0);
        let malformed = statement(FN_DAMAGE_OBJECT, &[]);
        ScriptVm::execute(&malformed, &[], &esm, &mut rpg, &ctx);
        assert!(rpg.destruction_stages.is_empty());
        hit(&mut dir, &mut ai, &mut rpg, &esm, 10.0);
        ScriptVm::execute(&observe, &[], &esm, &mut rpg, &ctx);
        assert_eq!(rpg.script_locals[&(id, 2)], 1.0);
        let tick = |dir: &mut ScriptDirector, ai: &mut RadiantAiState, rpg: &mut RpgState, scene: &Scene| {
            dir.step(0.25, 12.0, Vec3::ZERO, scene, &esm, rpg, ai, &mut [])
        };
        tick(&mut dir, &mut ai, &mut rpg, &scene); // Not loaded.
        scene.terminals.push(terminal);
        rpg.disabled_refs.insert(id);
        tick(&mut dir, &mut ai, &mut rpg, &scene);
        assert_eq!(rpg.destruction_stages[&id], (10.0, 1));
        rpg.disabled_refs.remove(&id);
        for _ in 0..12 { tick(&mut dir, &mut ai, &mut rpg, &scene); }
        assert_eq!(rpg.destruction_stages[&id], (20.0, 2));
        assert!(rpg.disabled_refs.contains(&id));
        assert!(!rpg.destroyed_refs.contains(&id));
        ScriptVm::execute(&statement(FN_CLEAR_DESTRUCTION, &[]), &[], &esm, &mut rpg, &ctx);
        assert!(rpg.is_ref_enabled(&esm, id) && !rpg.destruction_stages.contains_key(&id));
        let absent = ScriptContext { self_ref_id: 302, self_base_id: base + 1, ..ctx };
        ScriptVm::execute(&observe, &[], &esm, &mut rpg, &absent);
        assert_eq!(rpg.script_locals[&(id, 2)], 1.0, "missing profile must not assign zero");
    }

    #[test]
    fn scripted_dialogue_consumes_one_grant_and_preserves_info_and_done_replacements() {
        use crate::radiant::{script_package, SCRIPT_PACKAGE_SLOT};
        use crate::script::{FN_ADD_SCRIPT_PACKAGE, FN_GET_IS_CURRENT_PACKAGE};
        use openbryo_formats::esm::{PackageDialogue, PackageRecord, PackageTarget, PACK_TYPE_DIALOGUE};
        // Concrete topics, null openers and ordinary GREETING use the same
        // completion lifetime. Both callback paths can re-grant the same ID.
        for (topic, info_grant, done_grant) in [
            (Some(501), None, None), (Some(500), None, None), (None, None, None),
            (Some(501), Some(301), None), (Some(501), Some(302), None),
            (Some(501), None, Some(301)), (Some(501), None, Some(302)),
        ] {
            let (_, mut scene) = empty_test_world();
            scene.actors.push(make_actor(101, 201, "Speaker", Vec3::ZERO));
            let mut db = DialogueDatabase::default();
            let args = [1, 0, b'r', 1, 0];
            let grant = |id| CompiledScript { bytecode: statement(FN_ADD_SCRIPT_PACKAGE, &args), refs: vec![id] };
            let dial = topic.unwrap_or(500);
            let name = if dial == 500 { "GREETING" } else { "Offer" };
            db.topics.insert(dial, DialogueTopic { form_id: dial, edid: name.into(), full_name: name.into(),
                dialogue_type: 0, flags: 0 });
            db.topic_infos.insert(dial, vec![0]);
            db.speaker_infos.insert(201, vec![0]);
            db.infos.push(DialogueInfo {
                form_id: 601, dial_id: dial, quest_id: 0, flags: 0, prev_info_id: None, prompt_override: None,
                responses: vec!["Offer".into()], response_numbers: vec![1], response_sound_id: None,
                conditions: vec![], linked_topics: vec![], follow_up_infos: vec![], add_topics: vec![],
                speaker_id: Some(201), result_scripts: info_grant.map(grant).into_iter().collect(), end_scripts: vec![],
            });
            let mut esm = crate::rpg::test_dialogue_esm(db);
            let mut npc = crate::combat::test_support::npc(201, &[], 0, false, None);
            npc.script_id = Some(602);
            esm.npcs.insert(201, npc);
            let command = if done_grant.is_some() { FN_ADD_SCRIPT_PACKAGE } else { FN_GET_IS_CURRENT_PACKAGE };
            let bytecode = event_block(BLOCK_ON_PACKAGE_DONE, &args, &statement(command, &[1, 0, b'r', 2, 0]));
            esm.scripts.insert(602, ScriptRecord {
                form_id: 602, edid: String::new(), script_type: 0, ref_count: 2, compiled_size: bytecode.len() as u32,
                var_count: 0, bytecode, vars: vec![], refs: vec![301, done_grant.unwrap_or(301)],
            });
            for id in [301, 302] {
                esm.packages.insert(id, PackageRecord {
                    form_id: id, edid: String::new(), package_type: PACK_TYPE_DIALOGUE, flags: 0x1004,
                    location: None, schedule: Default::default(), conditions: vec![],
                    target: Some(PackageTarget { target_type: 0, target_id: PLAYER_REF_ID, count_or_dist: 180 }),
                    on_begin_script: None, on_change_script: None,
                    on_end_script: Some(CompiledScript { bytecode: statement(FN_GET_IS_CURRENT_PACKAGE, &args), refs: vec![id] }),
                });
                esm.package_dialogues.insert(id, PackageDialogue { fov: 0.0, topic, flags: 0, say_to: false });
            }
            let mut rpg = RpgState::default();
            rpg.world_actors.record(ActorWorldPlacement {
                actor_ref_id: 101, base_id: 201, is_creature: false, edid: String::new(), cell_id: 1,
                cell_name: "Test".into(), world_edid: String::new(), pos: [0.0; 3], yaw_rad: 0.0,
                active_pack_id: None, is_following_player: false, is_dead: false, hp: 100.0,
            });
            let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
            let mut dir = ScriptDirector::new();
            let mut ai = RadiantAiState::new(&scene, &esm);
            let pos = Vec3::X.scale(100.0);
            let tick = |ai: &mut RadiantAiState, dir: &mut ScriptDirector, rpg: &mut RpgState, live: &mut [ActorRuntime]| {
                let ev = ai.step(0.05, 12.0, pos, true, None, &scene, &esm, rpg, live);
                dir.apply_radiant_events(&ev, &scene, &esm, rpg, ai, live, pos, 12.0);
                ev
            };
            let ctx = ScriptContext { self_ref_id: 101, self_base_id: 201, owner_id: 101, ..Default::default() };
            for attempt in 0..2 {
                let report = ScriptVm::execute_compiled(&grant(301), &esm, &mut rpg, &ctx);
                dir.ingest_external_report(report, &scene, &esm, &mut rpg, &mut ai, &mut actors, pos, 12.0);
                assert!(dir.pending_force_greets.is_empty(), "replacing a queued invocation cancels its prompt");
                tick(&mut ai, &mut dir, &mut rpg, &mut actors);
                assert_eq!(dir.pending_force_greets.len(), 1);
                assert_eq!(script_package(&rpg, 101), Some(301));
                if attempt == 1 {
                    let far = pos.scale(4.0);
                    assert!(dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut actors, far, 12.0).is_none());
                    assert_eq!(ai.override_package(0), Some(301));
                    tick(&mut ai, &mut dir, &mut rpg, &mut actors);
                }
            }
            assert!(!dir.block_type_counts.contains_key(&BLOCK_ON_PACKAGE_DONE));
            let (_, session, _) = dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut actors, pos, 12.0).unwrap();
            assert_eq!(session.current_info_id, Some(601));
            assert_eq!(dir.block_type_counts[&BLOCK_ON_PACKAGE_DONE], 1);
            let expected = done_grant.or(info_grant);
            assert_eq!(script_package(&rpg, 101), expected);
            assert_eq!(rpg.world_actors.get(101).unwrap().active_pack_id, expected);
            assert_eq!(ai.override_package(0), expected);
            let ev = tick(&mut ai, &mut dir, &mut rpg, &mut actors);
            assert_eq!(ev.package_scripts.len(), 1, "retiring a package runs POEA once");
            assert_eq!(ai.actor_snapshot(0).unwrap().active_pack_id, expected);
            assert_eq!(dir.block_type_counts[&BLOCK_ON_PACKAGE_DONE], 1, "End aliases Done");
            assert_eq!(dir.pending_force_greets.len(), usize::from(expected.is_some()));
            assert!(rpg.said_infos.is_empty());
            assert_eq!(rpg.script_locals.contains_key(&(101, SCRIPT_PACKAGE_SLOT)), expected.is_some());
            if expected.is_some() {
                assert!(dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut actors, pos, 12.0).is_some());
            }
        }
    }

    #[test]
    fn listener_area_requires_the_specific_live_continuous_trigger() {
        use crate::radiant::player_dialogue_area;
        use openbryo_formats::esm::{PackageLocation, PackageRecord, PackageTarget, PACK_TYPE_DIALOGUE};
        let (mut esm, mut scene) = empty_test_world();
        let mut rpg = RpgState::default();
        let mut pack = PackageRecord {
            form_id: 301, edid: String::new(), package_type: PACK_TYPE_DIALOGUE, flags: 0,
            schedule: Default::default(), location: Some(PackageLocation { loc_type: 0, loc_id: 401, radius: 0 }),
            target: Some(PackageTarget { target_type: 0, target_id: PLAYER_REF_ID, count_or_dist: 300 }),
            conditions: vec![], on_begin_script: None, on_end_script: None, on_change_script: None,
        };
        let inside = Vec3::X.scale(120.);
        scene.triggers.push(TriggerVolume {
            form_id: 402, base_id: 11, edid: String::new(), base_edid: String::new(), script_id: 601,
            pos: inside, rot: [0.; 3], half_extents: [40.; 3], prim_type: 1,
        });
        let bytecode = event_block(BLOCK_ON_TRIGGER, &[1, 0, b'r', 1, 0], &[]);
        esm.scripts.insert(601, ScriptRecord {
            form_id: 601, edid: String::new(), script_type: 0, ref_count: 1,
            compiled_size: bytecode.len() as u32, var_count: 0, bytecode, vars: vec![], refs: vec![PLAYER_REF_ID],
        });
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), None);
        esm.dialogue_target_locations.insert(301, PackageLocation { loc_type: 0, loc_id: 402, radius: 0 });
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, Vec3::ZERO), Some(false));
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), Some(true));
        rpg.disabled_refs.insert(402);
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), Some(false));
        rpg.disabled_refs.clear();
        rpg.destroyed_refs.insert(402);
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), Some(false));
        rpg.destroyed_refs.clear();
        pack.target.as_mut().unwrap().target_id = 102;
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), None);
        pack.target.as_mut().unwrap().target_id = PLAYER_REF_ID;
        esm.dialogue_target_locations.get_mut(&301).unwrap().radius = 128;
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), None);
        esm.dialogue_target_locations.get_mut(&301).unwrap().radius = 0;
        esm.scripts.get_mut(&601).unwrap().bytecode = event_block(BLOCK_ON_TRIGGER_ENTER, &[], &[]);
        assert_eq!(player_dialogue_area(&pack, &scene, &esm, &rpg, inside), None);
    }

    #[test]
    fn dialogue_package_revalidates_actor_topic_and_range_before_running_any_info_script() {
        use crate::script::{FN_SET_RESTRAINED, RESTRAINED_SLOT};
        use openbryo_formats::esm::{Condition, PackageDialogue, PackageLocation, PackageRecord,
            PackageTarget, CTDA_GET_OBJECTIVE_DISPLAYED, INFO_FLAG_SAY_ONCE, PACK_TYPE_DIALOGUE};
        let (_, mut scene) = empty_test_world();
        scene.actors.push(make_actor(101, 201, "Speaker", Vec3::ZERO));
        scene.actors.push(make_actor(102, 202, "Listener", Vec3::X.scale(100.0)));
        scene.markers.push(crate::scene::SceneMarker {
            form_id: 401, edid: String::new(), pos: Vec3::ZERO, rot_z: 0.0, is_furniture: false,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Other, linked_ref_id: None,
            patrol_idle_secs: None, is_patrol_point: false,
        });
        let mut db = DialogueDatabase::default();
        for (id, name) in [(500, "GREETING"), (501, "Offer")] {
            db.topics.insert(id, DialogueTopic { form_id: id, edid: name.into(), full_name: name.into(),
                dialogue_type: 0, flags: 0 });
            db.topic_infos.insert(id, vec![db.infos.len()]);
            db.infos.push(DialogueInfo {
                form_id: id + 100, dial_id: id, quest_id: 0, flags: INFO_FLAG_SAY_ONCE, prev_info_id: None,
                prompt_override: None, responses: vec![name.into()], response_numbers: vec![3],
                response_sound_id: None, conditions: if id == 500 { vec![] } else { vec![Condition {
                    operator: 0, comp_val: 1.0, func_id: CTDA_GET_OBJECTIVE_DISPLAYED,
                    param1: 700, param2: 2, run_on: 0, reference: 0,
                }] }, linked_topics: vec![], follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(201),
                result_scripts: vec![CompiledScript {
                    bytecode: statement(FN_SET_RESTRAINED, &[1, 0, b'n', 1, 0, 0, 0]), refs: vec![],
                }], end_scripts: vec![],
            });
        }
        db.speaker_infos.insert(201, vec![0, 1]);
        let mut esm = crate::rpg::test_dialogue_esm(db);
        let mut rpg = RpgState::default();
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();
        for (id, say_to, target) in [(301, false, PLAYER_REF_ID), (302, true, 102), (303, false, 102),
            (304, true, PLAYER_REF_ID), (305, false, 999), (306, false, PLAYER_REF_ID)] {
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: String::new(), package_type: PACK_TYPE_DIALOGUE, flags: 0,
                schedule: Default::default(), location: Some(PackageLocation { loc_type: 0, loc_id: 401, radius: 0 }),
                target: Some(PackageTarget { target_type: 0, target_id: target, count_or_dist: 750 }),
                conditions: vec![], on_begin_script: None, on_end_script: None, on_change_script: None,
            });
            esm.package_dialogues.insert(id, PackageDialogue {
                fov: 0.0, topic: Some(if id == 306 { 999 } else { 501 }), flags: 0, say_to,
            });
        }
        let near = Vec3::X.scale(600.0);
        let far = Vec3::X.scale(751.0);
        let tick = |ai: &mut RadiantAiState, dir: &mut ScriptDirector, rpg: &mut RpgState, live: &mut [ActorRuntime], pos| {
            let events = ai.step(0.05, 12.0, pos, true, None, &scene, &esm, rpg, live);
            dir.apply_radiant_events(&events, &scene, &esm, rpg, ai, live, pos, 12.0);
        };
        ai.set_override_package(0, Some(301));
        tick(&mut ai, &mut dir, &mut rpg, &mut live, near);
        assert!(dir.pending_force_greets.is_empty(), "ineligible topic must not fall back to GREETING");
        rpg.displayed_objectives.insert((700, 2));
        tick(&mut ai, &mut dir, &mut rpg, &mut live, far);
        assert!(dir.pending_force_greets.is_empty());
        for _ in 0..3 { tick(&mut ai, &mut dir, &mut rpg, &mut live, near); }
        assert_eq!(dir.pending_force_greets.len(), 1);
        rpg.displayed_objectives.clear(); // Eligibility lost while another prompt owned the menu.
        assert!(dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut live, near, 12.0).is_none());
        rpg.displayed_objectives.insert((700, 2));
        tick(&mut ai, &mut dir, &mut rpg, &mut live, near);
        assert!(dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut live, far, 12.0).is_none());
        for disabled in [101, 401] {
            tick(&mut ai, &mut dir, &mut rpg, &mut live, near);
            assert_eq!(dir.pending_force_greets.len(), 1);
            rpg.disabled_refs.insert(disabled);
            assert!(dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut live, near, 12.0).is_none());
            rpg.disabled_refs.remove(&disabled);
        }
        for pack in [305, 306] {
            ai.set_override_package(0, Some(pack));
            tick(&mut ai, &mut dir, &mut rpg, &mut live, near);
            assert!(dir.pending_force_greets.is_empty() && dir.scene_queue.is_empty());
        }
        assert!(rpg.said_infos.is_empty() && !rpg.script_locals.contains_key(&(101, RESTRAINED_SLOT)));
        ai.set_override_package(0, Some(301));
        tick(&mut ai, &mut dir, &mut rpg, &mut live, near);
        let (_, session, _) = dir.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut live, near, 12.0).unwrap();
        assert_eq!(session.current_voice_line(), Some((0, 501, 601, 3)));
        assert_eq!(rpg.script_locals[&(101, RESTRAINED_SLOT)], 1.0);
        assert!(rpg.said_infos.contains(&601) && !rpg.said_infos.contains(&600));
        assert!(DialogueSession::package_topic(&esm, &rpg, &scene.actors[0], None, Some(501)).is_none());
        rpg.said_infos.clear();
        assert!(DialogueSession::package_topic(&esm, &rpg, &scene.actors[1], None, Some(501)).is_none());
        for (package, kind, id) in [(302, SayKind::SayTo, 102), (303, SayKind::StartConversation, 102),
            (304, SayKind::SayTo, PLAYER_REF_ID)] {
            ai.set_override_package(0, Some(package));
            for _ in 0..2 { tick(&mut ai, &mut dir, &mut rpg, &mut live, near); }
            let line = dir.scene_queue.pop_front().unwrap();
            assert_eq!((line.kind, line.speaker_ref_id, line.target_ref_id), (kind, 101, Some(id)));
            assert!(dir.scene_queue.is_empty() && dir.pending_force_greets.is_empty());
        }
    }

    #[test]
    fn patrol_result_runs_as_the_actor_and_say_to_done_releases_only_that_speaker() {
        use crate::script::{FN_SAY_TO, FN_SET_RESTRAINED, RESTRAINED_SLOT};
        use openbryo_formats::esm::{PackageLocation, PackageRecord, PatrolAction, PACK_TYPE_PATROL};
        let (_, mut scene) = empty_test_world();
        let mut db = DialogueDatabase::default();
        for (idx, topic_id) in [71, 72].into_iter().enumerate() {
            db.topic_infos.insert(topic_id, vec![idx]);
            db.infos.push(DialogueInfo {
                form_id: topic_id + 100, dial_id: topic_id, quest_id: 0, flags: 0, prev_info_id: None,
                prompt_override: None, responses: vec!["Line".into()], response_numbers: vec![1],
                response_sound_id: None, conditions: vec![], linked_topics: vec![], follow_up_infos: vec![],
                add_topics: vec![], speaker_id: Some(503), result_scripts: vec![], end_scripts: vec![],
            });
        }
        let mut esm = crate::rpg::test_dialogue_esm(db);
        let mut npc = crate::combat::test_support::npc(503, &[], 0, false, None);
        npc.script_id = Some(601);
        esm.npcs.insert(503, npc);
        let actor = 0x0300_0101;
        scene.actors.push(make_actor(actor, 503, "Patroller", Vec3::ZERO));
        scene.actors.push(make_actor(502, 503, "Other", Vec3::X.scale(250.0)));
        scene.markers.push(crate::scene::SceneMarker {
            form_id: 801, edid: String::new(), pos: Vec3::ZERO, rot_z: 0.0, is_furniture: false,
            furniture_kind: openbryo_formats::esm::FurnitureKind::Other, linked_ref_id: None,
            patrol_idle_secs: Some(0.5), is_patrol_point: true,
        });
        esm.packages.insert(951, PackageRecord {
            form_id: 951, edid: String::new(), package_type: PACK_TYPE_PATROL, flags: 0,
            schedule: Default::default(), location: Some(PackageLocation { loc_type: 0, loc_id: 801, radius: 0 }),
            target: None, conditions: vec![], on_begin_script: None, on_end_script: None, on_change_script: None,
        });
        esm.patrol.repeatable.insert(951, false);
        let say_to = |slot| statement(FN_SAY_TO, &[3, 0, b'r', 1, 0, b'r', slot, 0, b'n', 1, 0, 0, 0]);
        let hold = |value| statement(FN_SET_RESTRAINED, &[1, 0, b'n', value, 0, 0, 0]);
        esm.patrol.actions.insert(801, PatrolAction {
            script: Some(CompiledScript { bytecode: [hold(1), say_to(2)].concat(), refs: vec![PLAYER_REF_ID, 71] }),
            ..Default::default()
        });
        let bytecode = [
            event_block(BLOCK_SAY_TO_DONE, &[1, 0, b'r', 2, 0], &say_to(3)),
            event_block(BLOCK_SAY_TO_DONE, &[1, 0, b'r', 3, 0], &hold(0)),
        ].concat();
        esm.scripts.insert(601, ScriptRecord {
            form_id: 601, edid: String::new(), script_type: 0, ref_count: 3,
            compiled_size: bytecode.len() as u32, var_count: 0, bytecode, vars: vec![], refs: vec![PLAYER_REF_ID, 71, 72],
        });
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::new(&scene, &esm);
        ai.set_override_package(0, Some(951));
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();
        let mut lines = Vec::new();
        let mut stops = 0;
        let mut done = Vec::new();
        for frame in 0..55 {
            let events = ai.step(0.05, 12.0, Vec3::X, true, None, &scene, &esm, &rpg, &mut live);
            stops += events.patrol_arrivals.len();
            for lifecycle in &events.package_lifecycle {
                if lifecycle.kind == crate::radiant::PackageLifecycleKind::Done { done.push(frame); }
            }
            let mut out = dir.apply_radiant_events(&events, &scene, &esm, &mut rpg, &mut ai, &mut live, Vec3::X, 12.0);
            out.merge(dir.step(0.05, 12.0, Vec3::X, &scene, &esm, &mut rpg, &mut ai, &mut live));
            for speech in out.speech_starts {
                assert_eq!((speech.speaker_ref_id, speech.target_ref_id), (actor, Some(PLAYER_REF_ID)));
                lines.push(speech.topic_id);
                dir.sync_speech_audio(speech.info_form_id, speech.response_num, 0.9);
            }
            if frame < 35 { assert_eq!(rpg.script_locals[&(actor, RESTRAINED_SLOT)], 1.0); }
        }
        assert_eq!(stops, 1);
        assert_eq!(lines, [71, 72]);
        assert!(done.len() == 1 && done[0] > 35);
        assert_eq!(rpg.script_locals[&(actor, RESTRAINED_SLOT)], 0.0);
        for other in [502, 503, 801, PLAYER_REF_ID] {
            assert!(!rpg.script_locals.contains_key(&(other, RESTRAINED_SLOT)));
        }
    }

    #[test]
    fn weapon_on_hit_sees_the_exact_impact_ref_without_a_victim_script() {
        use crate::combat::test_support::{pistol, WEAP_PISTOL};
        use crate::script::{FN_GET_CONTAINER, FN_GET_OWNER_LAST_TARGET};
        use openbryo_formats::esm::{BaseObject, SCRV_REF_TAG};
        let (mut esm, mut scene) = empty_test_world();
        let victim = 0x0300_0123;
        scene.actors.push(make_actor(victim, 201, "Target", Vec3::Y));
        esm.weapons.insert(WEAP_PISTOL, pistol());
        esm.base_objects.insert(WEAP_PISTOL, BaseObject {
            form_id: WEAP_PISTOL, sig: *b"WEAP", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(301), furn_marker_flags: 0,
        });
        let target = assign_call(b'f', 1, FN_GET_OWNER_LAST_TARGET, &[]);
        let owner = assign_call(b'f', 2, FN_GET_CONTAINER, &[]);
        let bytecode = [
            event_block(BLOCK_ON_EQUIP, &[], &target),
            event_block(BLOCK_ON_HIT, &[], &[target, owner].concat()),
        ].concat();
        esm.scripts.insert(301, ScriptRecord {
            form_id: 301, edid: String::new(), script_type: 0, ref_count: 2,
            compiled_size: bytecode.len() as u32, var_count: 2, bytecode, vars: vec![],
            refs: vec![SCRV_REF_TAG | 1, SCRV_REF_TAG | 2],
        });
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut director = ScriptDirector::new();
        director.on_item_equip(WEAP_PISTOL, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut actors, Vec3::ZERO, 12.0);
        assert!(!rpg.script_locals.contains_key(&(WEAP_PISTOL, 1)));
        for (attacker, hit) in [(PLAYER_REF_ID, victim), (victim, PLAYER_REF_ID)] {
            let base = if hit == victim { 201 } else { crate::polish::PLAYER_BASE_ID };
            director.on_hit(hit, base, attacker, Some(WEAP_PISTOL), &scene, &esm,
                &mut rpg, &mut ai, &mut actors, Vec3::ZERO, 12.0);
            assert_eq!(rpg.script_ref_locals[&(WEAP_PISTOL, 1)], hit);
            assert_eq!(rpg.script_ref_locals[&(WEAP_PISTOL, 2)], attacker);
        }
        director.on_hit(victim, 201, 0, Some(WEAP_PISTOL), &scene, &esm,
            &mut rpg, &mut ai, &mut actors, Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_ref_locals[&(WEAP_PISTOL, 1)], PLAYER_REF_ID);
        assert_eq!(director.block_type_counts[&BLOCK_ON_HIT], 2);
    }

    #[test]
    fn space_entry_reaches_onload_quests_and_references_until_one_game_mode_dispatch() {
        use crate::script::FN_IS_PLAYER_MOVING_INTO_NEW_SPACE;
        use openbryo_formats::esm::{BaseObject, QuestRecord};
        let (mut esm, mut scene) = empty_test_world();
        let term = test_terminal(201);
        esm.base_objects.insert(term.base_id, BaseObject {
            form_id: term.base_id, sig: *b"TERM", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: Vec::new(), open_sound_id: None,
            close_sound_id: None, script_id: Some(301), furn_marker_flags: 0,
        });
        scene.terminals.push(term);
        esm.quests.insert(401, QuestRecord {
            conditions: Vec::new(),
            form_id: 401, edid: String::new(), full_name: String::new(), flags: 1, priority: 0,
            script_id: Some(301), stages: Vec::new(), objectives: Vec::new(),
        });
        let query = |slot| assign_call(b's', slot, FN_IS_PLAYER_MOVING_INTO_NEW_SPACE, &[]);
        let bytecode = [event_block(BLOCK_ON_LOAD, &[], &query(1)), event_block(BLOCK_GAME_MODE, &[], &query(2))].concat();
        esm.scripts.insert(301, ScriptRecord {
            form_id: 301, edid: String::new(), script_type: 0, ref_count: 0,
            compiled_size: bytecode.len() as u32, var_count: 2, bytecode, vars: vec![], refs: vec![],
        });
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut director = ScriptDirector::new();
        // A direct load has no previous world sample or departing followers.
        assert_eq!(rpg.world_snapshot.player_moving_into_new_space(), None);
        director.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert_eq!(rpg.script_locals[&(201, 1)], 1.0);
        director.step(0.05, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        let pending = rpg.world_snapshot.clone();
        assert_eq!(pending.player_moving_into_new_space(), Some(true));
        assert!(!rpg.script_locals.contains_key(&(401, 2)));
        director.step(0.20, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(rpg.script_locals[&(201, 2)], 1.0);
        assert_eq!(rpg.script_locals[&(401, 2)], 1.0);
        assert_eq!(rpg.world_snapshot.player_moving_into_new_space(), Some(false));
        assert_eq!(pending.player_moving_into_new_space(), Some(true));
        director.step(0.25, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(rpg.script_locals[&(201, 2)], 0.0);
        assert_eq!(rpg.script_locals[&(401, 2)], 0.0);
    }

    #[test]
    fn travel_pack_distinguishes_loaded_portals_from_walking_and_unsampled_state() {
        use crate::portal::{transfer_followers_through_portal, ActorTemplateCache};
        use openbryo_formats::esm::{
            Condition, PackageRecord, PackageTarget, CTDA_IS_PLAYER_MOVING_INTO_NEW_SPACE, PACK_TYPE_FOLLOW,
        };
        let (mut esm, mut scene) = empty_test_world();
        let mut npc = crate::combat::test_support::npc(501, &[], 0, false, None);
        npc.packages = vec![601, 602, 603];
        esm.npcs.insert(501, npc);
        for (id, value) in [(601, Some(1.0)), (602, Some(0.0)), (603, None)] {
            let conditions = value.into_iter().map(|comp_val| Condition {
                operator: 0, func_id: CTDA_IS_PLAYER_MOVING_INTO_NEW_SPACE,
                param1: 0, param2: 0, comp_val, run_on: 0, reference: 0,
            }).collect();
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: String::new(), package_type: PACK_TYPE_FOLLOW, flags: 0,
                schedule: Default::default(), location: None, conditions,
                target: (id == 601).then_some(PackageTarget {
                    target_type: 0, target_id: PLAYER_REF_ID, count_or_dist: 0,
                }),
                on_begin_script: None, on_end_script: None, on_change_script: None,
            });
        }
        let mut rpg = RpgState::default();
        scene.is_interior = false;
        scene.actors.push(make_actor(201, 501, "Observer", Vec3::ZERO));
        let actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let ai = RadiantAiState::new(&scene, &esm);
        let selected = |rpg: &RpgState, scene: &Scene| {
            ai.select_active_package(0, 12.0, &scene.actors[0], scene, &esm, rpg).unwrap().form_id
        };
        assert_eq!(selected(&rpg, &scene), 603); // missing state cannot pass == 0
        let mut director = ScriptDirector::new();
        for (id, x) in [(11, 4095.0), (12, 4097.0)] {
            // Exterior streaming replaces the tile and samples the new position
            // without invoking an explicit load or transferring followers.
            scene.cell_form_id = Some(id);
            director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, Vec3::X.scale(x), false);
            assert_eq!(selected(&rpg, &scene), 602);
        }
        // A door or fast-travel destination is already loaded before the first
        // package is resolved, including travel within one exterior worldspace.
        for interior in [false, true] {
            let (_, mut dest) = empty_test_world();
            dest.is_interior = interior;
            dest.cell_form_id = Some(13);
            let moved = transfer_followers_through_portal(
                &scene, &actors, &ai, &dest, Vec3::ZERO, 0.0, &esm, &mut rpg, &mut ActorTemplateCache::new(),
            );
            assert_eq!(moved, vec![201]);
            assert_eq!(selected(&rpg, &scene), 601);
            let mut dest_ai = RadiantAiState::default();
            director.on_enter_cell(&dest, &esm, &mut rpg, &mut dest_ai, &mut [], Vec3::ZERO, 12.0);
            director.step(0.25, 12.0, Vec3::ZERO, &dest, &esm, &mut rpg, &mut dest_ai, &mut []);
            assert_eq!(selected(&rpg, &scene), 602);
        }
    }

    #[test]
    fn code_only_actor_staging_requires_real_operands_and_runs_once_per_loaded_owner() {
        use crate::script::{FN_GET_SELF, FN_MOVE_TO};
        use openbryo_formats::esm::{BaseObject, FurnitureKind, SCRV_REF_TAG};
        let (mut esm, mut scene) = empty_test_world();
        let cmd = [vec![0x1c, 0, 1, 0], statement(FN_MOVE_TO, &[1, 0, b'r', 2, 0])].concat();
        let load = event_block(BLOCK_ON_LOAD, &[], &[cmd.clone(), assign_call(b's', 1, FN_GET_SELF, &[])].concat());
        let game = event_block(BLOCK_GAME_MODE, &[], &assign_call(b's', 2, FN_GET_SELF, &[]));
        let script = ScriptRecord {
            form_id: 21, edid: String::new(), script_type: 0, ref_count: 2,
            compiled_size: (load.len() + game.len()) as u32, var_count: 2,
            bytecode: [load.clone(), game.clone()].concat(), vars: vec![], refs: vec![201, 401],
        };
        assert!(script.stages_actor_on_load(|a,d| (a,d) == (201,401)));
        for refs in [vec![SCRV_REF_TAG | 1, 401], vec![201, SCRV_REF_TAG | 2], vec![201], vec![0,401]] {
            let bad = ScriptRecord { refs, ..script.clone() };
            assert!(!bad.stages_actor_on_load(|_,_| true));
        }
        for bytecode in [
            load.clone(), event_block(BLOCK_GAME_MODE, &[], &cmd),
            [load, game.clone(), event_block(BLOCK_ON_TRIGGER_ENTER, &[], &[])].concat(),
            [event_block(BLOCK_ON_LOAD, &[], &statement(0x15, &cmd)), game].concat(),
        ] {
            let bad = ScriptRecord { bytecode, ..script.clone() };
            assert!(!bad.stages_actor_on_load(|_,_| true));
        }
        esm.scripts.insert(21, script);
        esm.base_objects.insert(11, BaseObject {
            form_id: 11, sig: *b"ACTI", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(21), furn_marker_flags: 0,
        });
        scene.actors.push(make_actor(201, 301, "Speaker", Vec3::ZERO));
        let marker = crate::scene::SceneMarker {
            form_id: 401, edid: String::new(), pos: Vec3::X, rot_z: 0., is_furniture: false,
            furniture_kind: FurnitureKind::Other, linked_ref_id: None, patrol_idle_secs: None,
            is_patrol_point: false,
        };
        let tv = TriggerVolume {
            form_id: 101, base_id: 11, edid: String::new(), base_edid: String::new(),
            script_id: 21, pos: Vec3::ZERO, rot: [0.; 3], half_extents: [1.; 3], prim_type: 1,
        };
        scene.triggers.push(tv.clone());
        let outside = Vec3::X.scale(500.);
        let mut state = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &state);
        let mut dir = ScriptDirector::new();
        let mut step = |dir: &mut ScriptDirector, scene: &Scene, state: &mut RpgState, entry: bool| {
            if entry {
                dir.on_enter_cell(scene, &esm, state, &mut ai, &mut actors, outside, 12.)
            } else {
                dir.step(0.01, 12., outside, scene, &esm, state, &mut ai, &mut actors)
            }.blocks_executed
        };
        assert_eq!(step(&mut dir, &scene, &mut state, true), 0, "missing destination");
        scene.markers.push(marker);
        state.disabled_refs.insert(101);
        assert_eq!(step(&mut dir, &scene, &mut state, true), 0, "disabled owner");
        state.disabled_refs.remove(&101);
        assert_eq!(step(&mut dir, &scene, &mut state, false), 1, "first enabled tick");
        assert_eq!(state.script_locals[&(101,1)], 101.);
        assert_eq!(step(&mut dir, &scene, &mut state, false), 0);
        scene.triggers.clear();
        assert_eq!(step(&mut dir, &scene, &mut state, false), 0);
        assert!(!dir.loaded_script_triggers.contains(&101));
        scene.triggers.push(tv);
        assert_eq!(step(&mut dir, &scene, &mut state, false), 1, "streamed back");
        assert_eq!(step(&mut dir, &scene, &mut state, false), 0);
        assert_eq!(step(&mut dir, &scene, &mut state, true), 1, "fresh scene entry");
    }

    #[test]
    fn activation_gate_runs_before_entry_and_only_once_per_loaded_window() {
        use crate::scene::ActivatorInstance;
        use crate::script::{FN_SET_DESTROYED, FN_UNLOCK};
        use openbryo_formats::esm::{BaseObject, SCRV_REF_TAG};
        let (mut esm, mut scene) = empty_test_world();
        let set = |flag| [vec![0x1c, 0, 1, 0], statement(FN_SET_DESTROYED, &[1, 0, b'n', flag, 0, 0, 0])].concat();
        let init = event_block(BLOCK_ON_LOAD, &[], &set(1));
        let enter = event_block(BLOCK_ON_TRIGGER_ENTER, &[], &set(0));
        let action = event_block(BLOCK_ON_ACTIVATE, &[], &statement(FN_UNLOCK, &[0, 0]));
        for (id, bytecode, target) in [
            (21, [init.clone(), enter.clone()].concat(), 201),
            (22, action, 201), (23, enter, 201), (24, init.clone(), SCRV_REF_TAG | 1), (25, init, 999),
        ] {
            esm.scripts.insert(id, ScriptRecord {
                form_id: id, edid: String::new(), script_type: 0, ref_count: 1,
                compiled_size: bytecode.len() as u32, var_count: 0, bytecode, vars: vec![], refs: vec![target],
            });
        }
        for id in [23,24] { assert!(!esm.scripts[&id].gates_activation_on_load(|_| true)); }
        esm.base_objects.insert(11, BaseObject {
            form_id: 11, sig: *b"TACT", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: Some("button.nif".into()), alt_textures: vec![],
            open_sound_id: None, close_sound_id: None, script_id: Some(22), furn_marker_flags: 0,
        });
        scene.activators.push(ActivatorInstance {
            form_id: 201, base_id: 11, edid: String::new(), name: "Request entry".into(),
            pos: Vec3::X, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false,
        });
        for (id, sid) in [(101, 21), (102, 25)] {
            scene.triggers.push(TriggerVolume {
                form_id: id, base_id: 12, edid: String::new(), base_edid: String::new(),
                script_id: sid, pos: Vec3::ZERO, rot: [0.; 3], half_extents: [1.; 3], prim_type: 1,
            });
        }
        let outside = Vec3::new(90., 0., 0.);
        for streamed in [false, true] {
            let mut dir = ScriptDirector::new();
            let mut ai = RadiantAiState::default();
            let mut rpg = RpgState::default();
            if !streamed {
                dir.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut [], outside, 12.);
            }
            dir.step(0.01, 12., outside, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(rpg.destroyed_refs, HashSet::from([201]));
            dir.on_activate(201, 11, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], outside, 12.);
            assert!(!rpg.unlocked_refs.contains(&201));
            for pos in [Vec3::ZERO, outside, outside] {
                dir.step(0.01, 12., pos, &scene, &esm, &mut rpg, &mut ai, &mut []);
                assert!(rpg.destroyed_refs.is_empty());
            }
            dir.on_activate(201, 11, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], outside, 12.);
            assert!(rpg.unlocked_refs.remove(&201));
            rpg.disabled_refs.insert(201);
            dir.on_activate(201, 11, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], outside, 12.);
            assert!(!rpg.unlocked_refs.contains(&201));
            rpg.disabled_refs.remove(&201);
            let (_, empty) = empty_test_world();
            dir.step(0.01, 12., outside, &empty, &esm, &mut rpg, &mut ai, &mut []);
            dir.step(0.01, 12., outside, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(rpg.destroyed_refs, HashSet::from([201]));
        }
    }

    #[test]
    fn controlled_model_load_precedes_triggers_and_game_mode_waits_for_enable() {
        use crate::scene::ActivatorInstance;
        use crate::script::{FN_HAS_LOADED_3D, FN_PLAY_GROUP};
        use openbryo_formats::esm::BaseObject;
        let (mut esm, mut scene) = empty_test_world();
        let model = 101;
        esm.initially_disabled_refs.insert(model);
        esm.base_objects.insert(11, BaseObject {
            form_id: 11, sig: *b"ACTI", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: Some("test.nif".into()), alt_textures: vec![],
            open_sound_id: None, close_sound_id: None, script_id: Some(21), furn_marker_flags: 0,
        });
        scene.activators.push(ActivatorInstance {
            form_id: model, base_id: 11, edid: String::new(), name: String::new(),
            pos: Vec3::ZERO, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false,
        });
        scene.triggers.push(TriggerVolume {
            form_id: 102, base_id: 12, edid: String::new(), base_edid: String::new(),
            script_id: 22, pos: Vec3::ZERO, rot: [0.; 3], half_extents: [1.; 3], prim_type: 1,
        });
        let play = |id| statement(FN_PLAY_GROUP, &[2, 0, id, 0, b'n', 1, 0, 0, 0]);
        let check = |slot| assign_call(b's', slot, FN_HAS_LOADED_3D, &[]);
        let load = event_block(BLOCK_ON_LOAD, &[], &[play(6), check(1)].concat());
        let game = event_block(BLOCK_GAME_MODE, &[], &[play(3), check(2)].concat());
        let trigger = event_block(BLOCK_ON_LOAD, &[], &[vec![0x1c, 0, 1, 0], play(5)].concat());
        for (id, bytecode) in [(21, [load, game].concat()), (22, trigger)] {
            esm.scripts.insert(id, ScriptRecord {
                form_id: id, edid: String::new(), script_type: 0, ref_count: 1,
                compiled_size: bytecode.len() as u32, var_count: 2, bytecode, vars: vec![], refs: vec![model],
            });
        }
        for streamed in [false, true] {
            let mut dir = ScriptDirector::new();
            let mut ai = RadiantAiState::default();
            let mut rpg = RpgState::default();
            if !streamed { dir.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.); }
            dir.step(0.01, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(dir.object_groups[&model], (5, 0.));
            assert_eq!(rpg.script_locals[&(model, 1)], 0.);
            dir.step(0.25, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert!(!rpg.script_locals.contains_key(&(model, 2)));
            assert!(rpg.set_ref_enabled(&esm, model, true));
            dir.step(0.25, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(dir.object_groups[&model], (3, 0.));
            assert_eq!(rpg.script_locals[&(model, 2)], 1.);
            dir.step(0.1, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(dir.object_groups[&model], (3, 0.1));
            let (_, empty) = empty_test_world();
            dir.step(0.1, 12., Vec3::ZERO, &empty, &esm, &mut rpg, &mut ai, &mut []);
            assert!(dir.object_groups.is_empty() && !dir.fired_onload.contains(&model));
            assert!(dir.loaded_script_triggers.is_empty() && !rpg.actor_anim_groups.contains_key(&model));
            dir.step(0.01, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(dir.object_groups[&model], (5, 0.));
        }
    }

    #[test]
    fn water_object_needs_the_current_live_activator_and_authored_idle_guards() {
        use crate::scene::ActivatorInstance;
        use crate::script::{FN_IS_WATER_OBJECT, FN_UNLOCK};
        use openbryo_formats::esm::{eval_condition_with_esm, BaseObject, Condition, IdleRecord, WatrRecord};
        let (mut esm, mut scene) = empty_test_world();
        scene.actors.push(make_actor(901, 801, "User", Vec3::X));
        esm.waters.insert(40, WatrRecord { form_id: 40, edid: String::new(), full_name: String::new(),
            noise_tex: String::new(), opacity: 0, flags: 0, material: 0, ambient_sound_id: None,
            actor_effect_id: None, variant_ids: [None;3], damage_per_sec: 0, shallow_color: [0;4],
            deep_color: [0;4], reflection_color: [0;4], fog_near: 0., fog_far: 0. });
        for (id, link) in [(101, Some(40)), (102, None), (103, Some(41)), (104, Some(40))] {
            esm.base_objects.insert(id, BaseObject { form_id: id, sig: *b"ACTI", edid: "WaterPump".into(),
                full_name: "Tap".into(), desc: String::new(), model: None, alt_textures: vec![],
                open_sound_id: None, close_sound_id: None, script_id: (id == 104).then_some(500), furn_marker_flags: 0 });
            esm.activation.activators.insert(id, link);
            scene.activators.push(ActivatorInstance { form_id: id + 100, base_id: id, edid: String::new(),
                name: "Tap".into(), pos: Vec3::ZERO, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false });
        }
        let bytecode = event_block(BLOCK_ON_ACTIVATE, &[], &statement(FN_UNLOCK, &[0, 0]));
        esm.scripts.insert(500, ScriptRecord { form_id: 500, edid: String::new(), script_type: 0, ref_count: 0,
            compiled_size: bytecode.len() as u32, var_count: 0, bytecode, vars: vec![], refs: vec![] });
        let guard = |func_id, param1| Condition { operator: 0, comp_val: 1., func_id, param1, param2: 0,
            run_on: 0, reference: 0 };
        // The fallback has a lower ID. ANAM controls sibling order.
        for (id, parent_id, prev_sibling_id, rows) in [
            (51, None, None, vec![guard(259,0)]),
            (52, Some(51), None, vec![guard(246,102)]),
            (53, Some(51), Some(52), vec![guard(304,0)]),
            (55, Some(53), None, vec![guard(72,7), guard(392,0)]),
            (54, Some(53), Some(55), vec![]),
        ] {
            esm.idles.insert(id, IdleRecord { form_id: id, parent_id, prev_sibling_id, edid: format!("Idle{id}"),
                kf_path: Some("animation.kf".into()), anim_flags: 7, loop_min: 0, loop_max: 0 });
            esm.activation.idle_conditions.insert(id, rows);
        }
        let mut dir = ScriptDirector::new();
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut act = |dir: &mut ScriptDirector, esm: &EsmIndex, rpg: &mut RpgState, who, id, base| {
            dir.on_activate(id, base, who, &scene, esm, rpg, &mut ai, &mut actors, Vec3::ZERO, 12.)
        };
        let check = |rpg: &mut RpgState, esm: &EsmIndex, actor, wanted: Option<bool>| {
            let mut ctx = rpg.build_condition_context(801, None, false, None);
            ctx.speaker_ref_id = 901;
            ctx.target_ref_id = actor;
            let row = Condition { run_on: 2, reference: actor, ..guard(304,0) };
            assert_eq!(eval_condition_with_esm(&row, &ctx, esm), wanted);
            assert_eq!(eval_condition_with_esm(&Condition { comp_val: 0., ..row }, &ctx, esm), wanted.map(|v| !v));
            assert_eq!(eval_condition_with_esm(&Condition { run_on: 1, ..row }, &ctx, esm), wanted);
            let caller = ScriptContext { owner_id: actor, self_ref_id: actor, ..Default::default() };
            rpg.script_locals.remove(&(actor, 4));
            let rep = ScriptVm::execute(&assign_call(b's', 4, FN_IS_WATER_OBJECT, &[]), &[], esm, rpg, &caller);
            assert!(rep.unknown_opcodes.is_empty());
            assert_eq!(rpg.script_locals.get(&(actor, 4)).copied(), wanted.map(|v| u8::from(v) as f32));
        };
        let pc = PLAYER_REF_ID;
        check(&mut rpg, &esm, pc, None);
        assert!(act(&mut dir, &esm, &mut rpg, pc, 201, 101).play_idles.is_empty());
        check(&mut rpg, &esm, pc, Some(true));
        check(&mut rpg, &esm, 901, None);
        dir.first_person = Some(true);
        let player = act(&mut dir, &esm, &mut rpg, pc, 201, 101);
        assert_eq!(player.play_idles[0].idle_id, 55);
        let npc = act(&mut dir, &esm, &mut rpg, 901, 201, 101);
        assert_eq!(npc.play_idles[0].idle_id, 54);
        assert!(npc.play_idles[0].player_first_person.is_none());
        check(&mut rpg, &esm, 901, Some(true));
        assert!(act(&mut dir, &esm, &mut rpg, pc, 202, 102).play_idles.is_empty());
        check(&mut rpg, &esm, pc, Some(false));
        check(&mut rpg, &esm, 901, Some(true));
        for (id, base) in [(203,103), (201,102), (202,101), (101,101), (999,101)] {
            assert!(act(&mut dir, &esm, &mut rpg, pc, id, base).play_idles.is_empty());
            check(&mut rpg, &esm, pc, None);
        }
        for id in [201, 104, 998] {
            let bad = act(&mut dir, &esm, &mut rpg, pc, id, 104);
            assert!(bad.activation_consumed && !rpg.unlocked_refs.contains(&id));
        }
        let veto = act(&mut dir, &esm, &mut rpg, pc, 204, 104);
        assert!(veto.activation_consumed && veto.play_idles.is_empty());
        assert!(rpg.unlocked_refs.contains(&204));
        let attempted = rpg.build_condition_context(0, None, false, None);
        assert_eq!(eval_condition_with_esm(&guard(259, 0), &attempted, &esm), Some(true));
        check(&mut rpg, &esm, pc, None);
        esm.enable_parents.insert(201, (299, false));
        dir.first_person = Some(false);
        assert_eq!(act(&mut dir, &esm, &mut rpg, pc, 201, 101).play_idles[0].idle_id, 54);
        assert!(act(&mut dir, &esm, &mut rpg, pc, 201, 0).play_idles.is_empty());
        check(&mut rpg, &esm, pc, None);
        act(&mut dir, &esm, &mut rpg, pc, 201, 101);
        rpg.disabled_refs.insert(299);
        check(&mut rpg, &esm, pc, None);
        assert!(act(&mut dir, &esm, &mut rpg, pc, 201, 101).activation_consumed);
        rpg.disabled_refs.remove(&299);
        check(&mut rpg, &esm, pc, None);
        rpg.destroyed_refs.insert(201);
        assert!(act(&mut dir, &esm, &mut rpg, pc, 201, 101).activation_consumed);
        rpg.destroyed_refs.remove(&201);
        assert!(act(&mut dir, &esm, &mut rpg, 990, 201, 101).play_idles.is_empty());
        check(&mut rpg, &esm, 990, None);
        for (id, rows) in [(55, vec![guard(258,0)]), (52, vec![guard(246,101)]), (51, vec![guard(259,0), guard(72,801)])] {
            let original = esm.activation.idle_conditions.insert(id, rows).unwrap();
            assert!(act(&mut dir, &esm, &mut rpg, pc, 201, 101).play_idles.is_empty());
            esm.activation.idle_conditions.insert(id, original);
        }
        let unknown_ctx = rpg.build_condition_context(0, None, false, None);
        for func_id in [117,127,601,258,226,397,227,224,464] {
            assert_eq!(eval_condition_with_esm(&Condition { comp_val:0., ..guard(func_id,0) }, &unknown_ctx, &esm), None);
        }
    }

    #[test]
    fn disabled_activators_wake_only_themselves_and_keep_forced_activation_separate() {
        use crate::scene::{ActivatorInstance, SceneMarker};
        use crate::script::{FN_ENABLE, FN_GET_LINKED_REF, FN_SET_DESTROYED, FN_UNLOCK};
        use openbryo_formats::esm::{BaseObject, FurnitureKind, SCRV_REF_TAG};
        let (mut esm, mut scene) = empty_test_world();
        let destroyed = |flag| statement(FN_SET_DESTROYED, &[1, 0, b'n', flag, 0, 0, 0]);
        let enable = statement(FN_ENABLE, &[0, 0]);
        let linked = assign_call(b'f', 1, FN_GET_LINKED_REF, &[]);
        let load = event_block(BLOCK_ON_LOAD, &[], &destroyed(1));
        let game = event_block(BLOCK_GAME_MODE, &[], &[
            enable.clone(), destroyed(0), linked, vec![0x1c, 0, 1, 0], enable.clone(),
        ].concat());
        let activate = event_block(BLOCK_ON_ACTIVATE, &[], &statement(FN_UNLOCK, &[0, 0]));
        let dotted = event_block(BLOCK_GAME_MODE, &[], &[vec![0x1c, 0, 1, 0], enable].concat());
        for (base, bytecode) in [(11, [load.clone(), game].concat()), (12, [load, dotted, activate].concat())] {
            esm.base_objects.insert(base, BaseObject {
                form_id: base, sig: *b"ACTI", edid: String::new(), full_name: "Relay".into(),
                desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
                close_sound_id: None, script_id: Some(base + 10), furn_marker_flags: 0,
            });
            esm.scripts.insert(base + 10, ScriptRecord {
                form_id: base + 10, edid: String::new(), script_type: 0, ref_count: 1,
                compiled_size: bytecode.len() as u32, var_count: 1, bytecode, vars: vec![],
                refs: vec![SCRV_REF_TAG | 1],
            });
        }
        for (id, base) in [(101, 11), (102, 11), (103, 11), (104, 12)] {
            scene.activators.push(ActivatorInstance {
                form_id: id, base_id: base, edid: String::new(), name: "Relay".into(),
                pos: Vec3::ZERO, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false,
            });
            scene.markers.push(SceneMarker {
                form_id: id, edid: String::new(), pos: Vec3::ZERO, rot_z: 0.,
                is_furniture: false, furniture_kind: FurnitureKind::Other, linked_ref_id: Some(id + 100),
                is_patrol_point: false, patrol_idle_secs: None,
            });
            esm.initially_disabled_refs.extend([id, id + 100]);
        }
        esm.initially_disabled_refs.insert(900);
        esm.enable_parents.insert(102, (900, false));
        for streamed in [false, true] {
            let mut dir = ScriptDirector::new();
            let mut ai = RadiantAiState::default();
            let mut rpg = RpgState::default();
            rpg.disabled_refs.insert(103);
            if !streamed {
                dir.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
                assert_eq!(rpg.destroyed_refs, HashSet::from([101]));
            }
            dir.step(0.25, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert!(dir.fired_onload.contains(&101));
            assert!(rpg.destroyed_refs.is_empty());
            assert_eq!(rpg.enabled_refs, HashSet::from([101, 201]));
            rpg.set_ref_enabled(&esm, 101, false);
            dir.step(0.25, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert!(!rpg.is_ref_enabled(&esm, 101));
            dir.on_activate(104, 12, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai,
                &mut [], Vec3::ZERO, 12.0);
            assert!(rpg.unlocked_refs.is_empty());
            let mut request = |rpg: &mut RpgState, scripted| {
                let mut report = ScriptExecReport::default();
                report.activate_requests.push((104, PLAYER_REF_ID, scripted));
                dir.ingest_external_report(report, &scene, &esm, rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
            };
            request(&mut rpg, false);
            assert!(rpg.unlocked_refs.is_empty());
            request(&mut rpg, true);
            assert!(rpg.unlocked_refs.remove(&104));
            rpg.destroyed_refs.insert(104);
            request(&mut rpg, true);
            rpg.destroyed_refs.remove(&104);
            rpg.disabled_refs.insert(104);
            request(&mut rpg, true);
            assert!(rpg.unlocked_refs.is_empty());
        }
    }

    #[test]
    fn swap_texture_applies_the_last_command_for_each_reference_and_node() {
        use crate::script::FN_SWAP_TEXTURE;
        let (esm, scene) = empty_test_world();
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut dir = ScriptDirector::new();
        let swap = |index, node: &str, name: &str| {
            let mut payload = vec![3, 0, b'r', index, 0];
            for text in [node, name] {
                payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
                payload.extend_from_slice(text.as_bytes());
            }
            statement(FN_SWAP_TEXTURE, &payload)
        };
        let code = [
            swap(1, "Pane:0", "one"), swap(1, "Pane:1", "two"),
            swap(2, "Pane:0", "three"), swap(1, "PANE:0", "Interface/Next"),
        ].concat();
        let report = ScriptVm::execute(&code, &[321, 322], &esm, &mut rpg, &ScriptContext::default());
        let out = dir.ingest_external_report(report, &scene, &esm, &mut rpg, &mut ai,
            &mut [], Vec3::ZERO, 12.0);
        assert_eq!(out.swap_textures.len(), 4);
        let path = |reference, node: &str| dir.active_swap_textures[&crate::TextureTarget {
            reference, node: node.into(),
        }].as_str();
        assert_eq!(path(321, "pane:0"), r"textures\interface\next.dds");
        assert_eq!(path(321, "pane:1"), r"textures\two.dds");
        assert_eq!(path(322, "pane:0"), r"textures\three.dds");
    }

    #[test]
    fn moveto_keeps_the_target_heading_and_the_first_cell_entry_events() {
        use openbryo_formats::esm::{CellMeta, DoorOwner, FurnitureKind};
        let (mut esm, scene) = empty_test_world();
        let (_, mut destination) = empty_test_world();
        let marker = 701;
        let pos = Vec3::new(10.0, 20.0, 30.0);
        destination.cell_form_id = Some(900);
        esm.interior_cells.push(CellMeta {
            form_id: 900, edid: "Destination".into(), full_name: "Destination".into(),
            is_interior: true, flags: 1, water_height: None, grid: None, lighting: None,
            world_form_id: None, child_grup: None, overlay_child_grups: vec![], owner_id: None,
            owner_rank: None, music_type_id: None, lighting_template_id: None, inherit_flags: 0,
            water_id: None, region_ids: vec![], image_space_id: None, encounter_zone_id: None,
            acoustic_space_id: None, ref_count: 0,
        });
        esm.door_owners.insert(marker, DoorOwner::Interior { cell_idx: 0 });
        esm.persistent_positions.insert(marker, pos.to_array());
        for (form_id, angle) in [(702, 1.0), (marker, -90.0f32)] {
            destination.markers.push(crate::scene::SceneMarker {
                form_id, edid: String::new(), pos, rot_z: angle.to_radians(),
                is_furniture: false, furniture_kind: FurnitureKind::Other, linked_ref_id: None,
                patrol_idle_secs: None, is_patrol_point: false,
            });
        }
        let mut dir = ScriptDirector::new();
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut report = ScriptExecReport::default();
        report.moved_refs.push((PLAYER_REF_ID, marker));
        let mut output = DirectorTickOutput::default();
        output.merge(dir.ingest_external_report(report, &scene, &esm, &mut rpg, &mut ai,
            &mut [], Vec3::ZERO, 12.0));
        assert_eq!(output.marker_yaw_deg(&scene), None);
        assert_eq!(output.player_teleport.take().unwrap().1, pos);
        assert_eq!(output.marker_yaw_deg(&destination), Some(270.0));
        let entry = DirectorTickOutput {
            music_changes: vec!["intro.mp3".into()],
            player_moved_to: Some(Vec3::ZERO), player_move_target: Some(702),
            open_state_changes: vec![(300, true)], ..Default::default()
        };
        let pending = output.merge_cell_entry(entry).unwrap();
        assert_eq!(output.music_changes, ["intro.mp3"]);
        assert!(output.player_moved_to.is_none() && output.open_state_changes.is_empty());
        assert_eq!(pending.player_move_target, Some(702));
        assert_eq!(pending.open_state_changes, [(300, true)]);
        assert!(pending.music_changes.is_empty());
    }

    #[test]
    fn talking_activator_routes_remote_speaker_and_restores_conditions_on_exit() {
        use crate::scene::ActivatorInstance;
        use crate::script::{FN_ACTIVATE, FN_LOCK, FN_SET_TALKING_ACTIVATOR_ACTOR, FN_UNLOCK};
        use openbryo_formats::esm::{
            BaseObject, Condition, DoorOwner, NpcRecord, PersistentActorMeta, TactRecord,
            CTDA_GET_IS_ID, CTDA_GET_IS_REFERENCE, CTDA_GET_IS_VOICE_TYPE,
            CTDA_IS_ACTOR_TALKING_THROUGH_ACTIVATOR,
        };
        const DEVICE: u32 = 501;
        const BASE: u32 = 502;
        const SPEAKER: u32 = 0x0500_0001; // cannot round-trip through an f32
        const NPC: u32 = 504;
        let (_, mut scene) = empty_test_world();
        let mut db = DialogueDatabase::default();
        for (id, name) in [(700, "GREETING"), (701, "Answer")] {
            db.topics.insert(id, DialogueTopic {
                form_id: id, edid: name.into(), full_name: name.into(), dialogue_type: 0, flags: 0,
            });
        }
        let condition = |func_id, param1| Condition {
            operator: 0, comp_val: 1.0, func_id, param1, param2: 0, run_on: 0, reference: 0,
        };
        let mut info = DialogueInfo {
            form_id: 710, dial_id: 700, quest_id: 0, flags: 0, prev_info_id: None,
            prompt_override: None, responses: vec!["Call".into()], response_numbers: vec![3],
            response_sound_id: None, conditions: vec![
                condition(CTDA_IS_ACTOR_TALKING_THROUGH_ACTIVATOR, 0),
                condition(CTDA_GET_IS_ID, NPC), condition(CTDA_GET_IS_REFERENCE, SPEAKER),
                condition(CTDA_GET_IS_VOICE_TYPE, 900),
            ],
            linked_topics: vec![701], follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(NPC),
            result_scripts: vec![CompiledScript { bytecode: statement(FN_UNLOCK, &[0, 0]), refs: vec![] }],
            end_scripts: vec![],
        };
        db.infos.push(info.clone());
        info.dial_id = 701;
        info.form_id = 711;
        info.flags = 1; // Goodbye
        info.linked_topics.clear();
        info.result_scripts.clear();
        info.end_scripts.push(CompiledScript { bytecode: statement(FN_LOCK, &[0, 0]), refs: vec![] });
        db.infos.push(info);
        db.speaker_infos.insert(NPC, vec![0, 1]);
        db.topic_infos.insert(700, vec![0]);
        db.topic_infos.insert(701, vec![1]);
        let mut esm = crate::rpg::test_dialogue_esm(db);
        esm.npcs.insert(NPC, NpcRecord {
            form_id: NPC, edid: "Remote".into(), full_name: "Operator".into(), is_female: false,
            acbs_flags: 0, level: 1, base_health: 50, aggression: 0, services: 0,
            race_id: None, voice_type_id: Some(900), template_id: None, hair_id: None,
            hair_color: None, eyes_id: None, head_parts: vec![], skeleton_model: None, inventory: vec![],
            item_counts: vec![], factions: vec![], packages: vec![], script_id: None, combat_style_id: None,
            class_id: None, starts_dead: false, repair_skill: 0, fggs: None, fgga: None, fgts: None,
            stats: Default::default(),
        });
        esm.persistent_actors.insert(SPEAKER, PersistentActorMeta {
            ref_id: SPEAKER, base_id: NPC, is_creature: false, edid: String::new(),
            home_owner: DoorOwner::Interior { cell_idx: 5 }, home_pos: [0.0; 3], home_rot_z: 0.0,
        });
        esm.voice_types.insert(900, "RemoteVoice".into());
        esm.talking_activators.insert(BASE, TactRecord {
            form_id: BASE, voice_type_id: Some(901), script_id: Some(600), ..Default::default()
        });
        esm.base_objects.insert(BASE, BaseObject {
            form_id: BASE, sig: *b"TACT", edid: String::new(), full_name: "Handset".into(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(600), furn_marker_flags: 0,
        });
        scene.activators.push(ActivatorInstance {
            form_id: DEVICE, base_id: BASE, edid: String::new(), name: "Handset".into(),
            pos: Vec3::ZERO, aabb: Aabb::EMPTY, is_radio: false, radio_starts_on: false,
        });
        let bind = statement(FN_SET_TALKING_ACTIVATOR_ACTOR, &[1, 0, b'r', 1, 0]);
        let bytecode = event_block(BLOCK_ON_ACTIVATE, &[], &bind);
        esm.scripts.insert(600, ScriptRecord {
            form_id: 600, edid: String::new(), script_type: 0, ref_count: 1,
            compiled_size: bytecode.len() as u32, var_count: 0, bytecode, vars: vec![], refs: vec![SPEAKER],
        });
        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::default();
        let mut rpg = RpgState::default();
        rpg.disabled_refs.insert(SPEAKER);
        let activate = |dir: &mut ScriptDirector, ai: &mut RadiantAiState, rpg: &mut RpgState, esm: &EsmIndex| {
            dir.on_activate(DEVICE, BASE, PLAYER_REF_ID, &scene, esm, rpg, ai, &mut [], Vec3::ZERO, 12.0)
        };
        assert!(activate(&mut dir, &mut ai, &mut rpg, &esm).activation_consumed);
        assert_eq!(rpg.talking_activator_actor(DEVICE), Some(SPEAKER));
        assert_eq!(dir.pending_talking_activator, None);
        // Force the consuming OnActivate script, reject non-player calls, then
        // bypass that script via plain Activate Player to invoke the native action.
        for (actor, scripted, expected) in [(PLAYER_REF_ID, true, None), (777, false, None),
            (PLAYER_REF_ID, false, Some(DEVICE))]
        {
            let mut report = ScriptExecReport::default();
            report.activate_requests.push((DEVICE, actor, scripted));
            dir.ingest_external_report(report, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
            assert_eq!(dir.pending_talking_activator, expected);
        }
        assert!(rpg.talked_to_npcs.is_empty());
        let (mut session, report) = dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.0).unwrap();
        assert!(rpg.talked_to_npcs.contains(&SPEAKER));
        assert!(!rpg.talked_to_npcs.contains(&DEVICE));
        assert_eq!(report.unlocked_refs, [SPEAKER]);
        assert_eq!(session.current_voice_line(), Some((0, 700, 710, 3)));
        assert_eq!(session.speaker_ref_id, SPEAKER);
        assert_eq!(session.speaker_name, "Operator");
        assert_eq!(esm.resolve_actor_voice_type(session.speaker_base_id, false), Some("RemoteVoice"));
        assert_eq!(session.choices[0].info_form_id, Some(711));
        assert!(rpg.world_snapshot.talking.is_talking(DEVICE));
        assert!(rpg.world_snapshot.talking.is_talking(SPEAKER));
        assert!(!session.choose_selected_with_scripts(&esm, &mut rpg, 12.0).closed);
        assert_eq!(session.current_info_id, Some(711));
        let outcome = session.choose_selected_with_scripts(&esm, &mut rpg, 12.0);
        assert!(outcome.closed);
        assert_eq!(outcome.script_report.locked_refs[0].0, SPEAKER);
        assert!(session.flush_end_scripts(&esm, &mut rpg, 12.0).locked_refs.is_empty());
        dir.sample_dialogue(&mut rpg, None);
        assert!(!rpg.world_snapshot.talking.is_talking(SPEAKER));
        assert!(dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.0).is_none());
        let (local, _) = DialogueSession::start_interactive(&esm, &mut rpg, SPEAKER, NPC,
            "Operator", None, false, scene.cell_form_id, 12.0);
        assert_eq!(local.current_info_id, None);
        // A device script can request GREETING from its own GameMode block
        // instead of calling Activate. Only the bound target owns the call.
        let say = |kind, target, topic| SayRequest {
            kind, speaker_ref_id: DEVICE, target_ref_id: Some(target), topic_id: topic,
        };
        for req in [say(SayKind::SayTo, PLAYER_REF_ID, 700), say(SayKind::Say, PLAYER_REF_ID, 700),
            say(SayKind::StartConversation, PLAYER_REF_ID, 701), say(SayKind::StartConversation, NPC, 700)] {
            dir.enqueue_say_request(req, &scene, &esm, &rpg);
            assert_eq!(dir.pending_talking_activator, None);
        }
        let call = |dir: &mut ScriptDirector, rpg: &RpgState| {
            dir.enqueue_say_request(say(SayKind::StartConversation, PLAYER_REF_ID, 700), &scene, &esm, rpg)
        };
        assert!(call(&mut dir, &rpg));
        assert!(!call(&mut dir, &rpg));
        rpg.destroyed_refs.insert(DEVICE);
        assert!(dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.).is_none());
        assert!(!call(&mut dir, &rpg));
        rpg.destroyed_refs.remove(&DEVICE);
        rpg.disabled_refs.insert(DEVICE);
        assert!(!call(&mut dir, &rpg));
        rpg.disabled_refs.remove(&DEVICE);
        assert!(!call(&mut dir, &RpgState::default()));
        assert_eq!(dir.pending_talking_activator, None);
        let mut invalid = rpg.clone();
        invalid.set_talking_activator_actor(DEVICE, 0x111111);
        assert!(!call(&mut dir, &invalid));
        let mut ordinary = scene.clone();
        ordinary.actors.push(make_actor(9001, 9002, "Local", Vec3::ZERO));
        let mut local_db = DialogueDatabase::default();
        local_db.topics.insert(700, esm.dialogue().topics[&700].clone());
        let mut local_info = esm.dialogue().infos[0].clone();
        local_info.speaker_id = Some(9002);
        local_info.conditions.clear();
        local_db.infos.push(local_info);
        local_db.topic_infos.insert(700, vec![0]);
        local_db.speaker_infos.insert(9002, vec![0]);
        let local_esm = crate::rpg::test_dialogue_esm(local_db);
        let request = SayRequest { kind: SayKind::StartConversation, speaker_ref_id: 9001,
            target_ref_id: Some(PLAYER_REF_ID), topic_id: 700 };
        assert!(dir.enqueue_say_request(request, &ordinary, &local_esm, &rpg));
        assert_eq!(dir.scene_queue.pop_back().unwrap().speaker_ref_id, 9001);
        assert_eq!(dir.pending_talking_activator, None);
        let count = dir.scene_queue.len();
        let command = ScriptVm::execute(
            &statement(crate::script::FN_START_CONVERSATION, &[2, 0, b'r', 1, 0, b'r', 2, 0]),
            &[PLAYER_REF_ID, 700], &esm, &mut rpg,
            &ScriptContext { self_ref_id: DEVICE, self_base_id: BASE, owner_id: DEVICE, ..Default::default() },
        );
        assert_eq!(command.say_requests.len(), 1);
        dir.ingest_external_report(command, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.);
        let (session, result) = dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.).unwrap();
        assert_eq!(dir.scene_queue.len(), count);
        assert_eq!(session.talking_activator_ref, Some(DEVICE));
        assert_eq!(session.speaker_ref_id, SPEAKER);
        assert_eq!(session.current_info_id, Some(710));
        assert_eq!(result.unlocked_refs, [SPEAKER]);
        assert_eq!(session.choices[0].info_form_id, Some(711));
        assert!(dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.).is_none());
        dir.sample_dialogue(&mut rpg, None);
        // A direct script StartConversation on an unbound TACT first runs the
        // device's own self-binding OnActivate handler. The resulting menu still
        // resolves the remote actor through the normal GREETING conditions.
        esm.scripts.get_mut(&600).unwrap().bytecode = event_block(BLOCK_ON_ACTIVATE, &[],
            &[bind, statement(FN_ACTIVATE, &[])].concat());
        let mut scripted_dir = ScriptDirector::new();
        let mut scripted_ai = RadiantAiState::default();
        let mut scripted_rpg = RpgState::default();
        let direct = ScriptVm::execute(
            &statement(crate::script::FN_START_CONVERSATION, &[2, 0, b'r', 1, 0, b'r', 2, 0]),
            &[PLAYER_REF_ID, 700], &esm, &mut scripted_rpg,
            &ScriptContext { self_ref_id: DEVICE, self_base_id: BASE, owner_id: DEVICE, ..Default::default() },
        );
        scripted_dir.ingest_external_report(
            direct, &scene, &esm, &mut scripted_rpg, &mut scripted_ai, &mut [], Vec3::ZERO, 12.0,
        );
        assert_eq!(scripted_rpg.talking_activator_actor(DEVICE), Some(SPEAKER));
        assert_eq!(scripted_dir.pending_talking_activator, Some(DEVICE));
        let (remote, _) = scripted_dir
            .take_talking_activator_dialogue(&scene, &esm, &mut scripted_rpg, 12.0)
            .unwrap();
        assert_eq!(remote.talking_activator_ref, Some(DEVICE));
        assert_eq!(remote.speaker_ref_id, SPEAKER);
        let mut disabled = RpgState::default();
        disabled.disabled_refs.insert(DEVICE);
        let mut disabled_dir = ScriptDirector::new();
        let disabled_report = ScriptVm::execute(
            &statement(crate::script::FN_START_CONVERSATION, &[2, 0, b'r', 1, 0, b'r', 2, 0]),
            &[PLAYER_REF_ID, 700], &esm, &mut disabled,
            &ScriptContext { self_ref_id: DEVICE, self_base_id: BASE, owner_id: DEVICE, ..Default::default() },
        );
        disabled_dir.ingest_external_report(
            disabled_report, &scene, &esm, &mut disabled, &mut RadiantAiState::default(),
            &mut [], Vec3::ZERO, 12.0,
        );
        assert_eq!(disabled_dir.pending_talking_activator, None);
        assert_eq!(disabled.talking_activator_actor(DEVICE), None);

        // Physical activation that calls Activate on self passes through once.
        let event = activate(&mut dir, &mut ai, &mut rpg, &esm);
        assert!(!event.activation_consumed);
        assert_eq!(event.blocks_executed, 1);
        assert_eq!(dir.pending_talking_activator, Some(DEVICE));
        let ctx = ScriptContext { self_ref_id: DEVICE, ..Default::default() };
        ScriptVm::execute(&statement(FN_SET_TALKING_ACTIVATOR_ACTOR, &[]), &[], &esm, &mut rpg, &ctx);
        assert_eq!(rpg.talking_activator_actor(DEVICE), None);
        assert!(dir.take_talking_activator_dialogue(&scene, &esm, &mut rpg, 12.0).is_none());
    }

    #[test]
    fn weapon_fire_requires_a_committed_volley_and_does_not_depend_on_hits() {
        use crate::combat::{test_support, PlayerAttack};
        use crate::script::{BLOCK_ON_FIRE, FN_GET_CONTAINER, FN_SHOW_MESSAGE};
        use openbryo_formats::esm::BaseObject;
        let (mut esm, scene) = empty_test_world();
        let mut gun = test_support::pistol();
        let id = gun.form_id;
        gun.combat.projectile_count = 7;
        esm.weapons.insert(id, gun);
        esm.base_objects.insert(id, BaseObject {
            form_id: id, sig: *b"WEAP", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(100), furn_marker_flags: 0,
        });
        let bytecode = event_block(BLOCK_ON_FIRE, &[], &[
            assign_call(b's', 1, FN_GET_CONTAINER, &[]),
            statement(FN_SHOW_MESSAGE, &[1, 0, b'r', 1, 0]),
        ].concat());
        esm.scripts.insert(100, ScriptRecord {
            form_id: 100, edid: String::new(), script_type: 0, ref_count: 1,
            compiled_size: bytecode.len() as u32, var_count: 1, bytecode, vars: vec![], refs: vec![101],
        });
        let mut dir = ScriptDirector::new();
        let mut state = RpgState::default();
        let mut ai = RadiantAiState::default();
        state.add_item(&esm, id, 1);
        state.equipped_weapon = Some(id);
        state.ammo_in_clip.insert(id, 1);
        let preview = |e: &EsmIndex, r: &RpgState| PlayerAttack::equipped(e, r, false, crate::rpg::StealthMovementKind::Still);
        let attack = preview(&esm, &state);
        assert_eq!(attack.pellets, 7);
        assert!(dir.block_type_counts.is_empty());
        let event = dir.commit_player_attack(attack, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.0).unwrap();
        assert_eq!(state.ammo_in_clip[&id], 0);
        assert_eq!(event.queued_messages, [101]);
        assert_eq!(state.script_locals[&(id, 1)], PLAYER_REF_ID as f32);
        assert!(dir.commit_player_attack(attack, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.0).is_none());
        assert_eq!(dir.block_type_counts[&BLOCK_ON_FIRE], 1);
        let event = dir.on_weapon_fire(Some(id), 909, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert_eq!(state.script_locals[&(id, 1)], 909.0);
        assert_eq!(event.queued_messages, [101]);
        let weapon = esm.weapons.get_mut(&id).unwrap();
        weapon.combat.ammo_use = 0;
        weapon.base_damage = 0;
        let remote = preview(&esm, &state);
        assert_eq!(remote.pellets, 0);
        assert!(dir.commit_player_attack(remote, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.0).is_some());
        assert_eq!(dir.block_type_counts[&BLOCK_ON_FIRE], 3);
        state.equipped_weapon = None;
        assert!(dir.commit_player_attack(remote, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.0).is_none());
        assert_eq!(dir.block_type_counts[&BLOCK_ON_FIRE], 3);
    }

    #[test]
    fn deferred_portal_activation_is_player_only_and_revalidated_once() {
        use crate::scene::DoorInstance;
        use openbryo_formats::esm::BaseObject;
        let (mut esm, mut scene) = empty_test_world();
        esm.door_bases.insert(101, 11);
        esm.base_objects.insert(11, BaseObject {
            form_id: 11, sig: *b"DOOR", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(21), furn_marker_flags: 0,
        });
        let bytes = event_block(BLOCK_ON_ACTIVATE, &[],
            &assign_call(b's', 1, crate::script::FN_GET_SELF, &[]));
        esm.scripts.insert(21, ScriptRecord {
            form_id: 21, edid: String::new(), script_type: 0, ref_count: 0,
            compiled_size: bytes.len() as u32, var_count: 1, bytecode: bytes, vars: vec![], refs: vec![],
        });
        let door = DoorInstance {
            form_id: 101, name: String::new(), pos: Vec3::ZERO, aabb: Aabb::EMPTY,
            dest_door_ref_id: 102, dest_pos: Vec3::ZERO, dest_rot: [0.; 3],
            dest_target: Some(DoorCellTarget::Interior { edid: "Room".into() }),
            dest_cell_name: String::new(), open_sound_path: None, lock: None, owner_id: None,
        };
        scene.doors.push(door.clone());
        let mut state = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut dir = ScriptDirector::new();
        let mut request = |dir: &mut ScriptDirector, scene: &Scene, state: &mut RpgState, actor, scripted| {
            let mut report = ScriptExecReport::default();
            report.activate_requests.push((101, actor, scripted));
            dir.ingest_external_report(report, scene, &esm, state, &mut ai, &mut [], Vec3::ZERO, 12.);
        };
        request(&mut dir, &scene, &mut state, 333, false);
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        for _ in 0..2 { request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false); }
        assert_eq!(dir.take_player_door(&scene, &esm, &state), Some(0));
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        assert!(!state.script_locals.contains_key(&(101, 1)));
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, true);
        assert_eq!(state.script_locals[&(101, 1)], 101.);
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false);
        state.disabled_refs.insert(101);
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        state.disabled_refs.clear();
        state.destroyed_refs.insert(101);
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false);
        state.destroyed_refs.clear();
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false);
        scene.doors[0].dest_door_ref_id = 103;
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        scene.doors.push(door);
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false);
        scene.doors.pop();
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
        request(&mut dir, &scene, &mut state, PLAYER_REF_ID, false);
        dir.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.);
        assert!(dir.take_player_door(&scene, &esm, &state).is_none());
    }

    #[test]
    fn furniture_game_mode_requires_one_live_owner_per_placement() {
        use crate::scene::FurnitureInstance;
        use crate::script::{FN_GET_SELF, FN_SHOW_MESSAGE};
        use openbryo_formats::esm::{BaseObject, FurnitureKind};
        let (mut esm, mut scene) = empty_test_world();
        let body = [assign_call(b's', 1, FN_GET_SELF, &[]),
            statement(FN_SHOW_MESSAGE, &[1, 0, b'r', 1, 0])].concat();
        for (base, sig, event) in [(11, *b"FURN", BLOCK_GAME_MODE), (12, *b"ACTI", BLOCK_GAME_MODE),
            (13, *b"FURN", BLOCK_ON_ACTIVATE)] {
            let script = base + 20;
            let bytecode = event_block(event, &[], &body);
            esm.base_objects.insert(base, BaseObject {
                form_id: base, sig, edid: String::new(), full_name: "Seat".into(),
                desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
                close_sound_id: None, script_id: Some(script), furn_marker_flags: 1 << 30,
            });
            esm.scripts.insert(script, ScriptRecord {
                form_id: script, edid: String::new(), script_type: 0, ref_count: 1,
                compiled_size: bytecode.len() as u32, var_count: 1, bytecode, vars: vec![], refs: vec![333],
            });
        }
        for (form_id, base_id) in [(101, 11), (101, 11), (102, 11), (103, 11), (104, 11), (105, 12), (106, 13)] {
            scene.furniture.push(FurnitureInstance {
                form_id, base_id, edid: String::new(), name: "Seat".into(), pos: Vec3::ZERO,
                rot_z: 0., aabb: Aabb::EMPTY, owner_id: None, markers: vec![], kind: FurnitureKind::Chair,
            });
        }
        let mut rpg = RpgState::default();
        rpg.disabled_refs.insert(103);
        rpg.destroyed_refs.insert(104);
        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::default();
        for _ in 0..2 {
            let tick = dir.step(0.25, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(tick.queued_messages, [333, 333]);
            assert_eq!(dir.pending_mesg_queue.pop_front(), Some((333, Some(101))));
            assert_eq!(dir.pending_mesg_queue.pop_front(), Some((333, Some(102))));
            assert!(dir.pending_mesg_queue.is_empty());
        }
        assert_eq!(rpg.script_locals[&(101, 1)], 101.);
        assert_eq!(rpg.script_locals[&(102, 1)], 102.);
        for id in 103..=106 { assert!(!rpg.script_locals.contains_key(&(id, 1))); }
        rpg.destroyed_refs.insert(101);
        rpg.disabled_refs.remove(&103);
        let tick = dir.step(0.25, 12., Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(tick.queued_messages.len(), 2);
        assert_eq!(dir.pending_mesg_queue.pop_front(), Some((333, Some(102))));
        assert_eq!(dir.pending_mesg_queue.pop_front(), Some((333, Some(103))));
    }

    #[test]
    fn portal_and_leaf_scripts_process_only_their_own_menu_choice() {
        use crate::script::{FN_GET_BUTTON_PRESSED, FN_SHOW_MESSAGE, FN_GET_SELF};
        use crate::scene::{DoorInstance, SwingDoorInstance};
        use openbryo_formats::esm::BaseObject;
        let (mut esm, mut scene) = empty_test_world();
        let base = 11;
        esm.base_objects.insert(base, BaseObject {
            form_id: base, sig: *b"DOOR", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(21), furn_marker_flags: 0,
        });
        let bytes = [
            event_block(BLOCK_ON_LOAD, &[], &assign_call(b's', 1, FN_GET_SELF, &[])),
            event_block(BLOCK_ON_ACTIVATE, &[], &statement(FN_SHOW_MESSAGE, &[1, 0, b'r', 1, 0])),
            event_block(BLOCK_MENU_MODE, &[], &assign_call(b's', 2, FN_GET_SELF, &[])),
            event_block(BLOCK_GAME_MODE, &[], &assign_call(b's', 3, FN_GET_BUTTON_PRESSED, &[])),
        ].concat();
        esm.scripts.insert(21, ScriptRecord {
            form_id: 21, edid: String::new(), script_type: 0, ref_count: 1,
            compiled_size: bytes.len() as u32, var_count: 3, bytecode: bytes, vars: vec![], refs: vec![301],
        });
        for id in [101, 103, 104, 105] {
            if id != 105 { esm.door_bases.insert(id, base); }
            scene.doors.push(DoorInstance {
                form_id: id, name: String::new(), pos: Vec3::ZERO, aabb: Aabb::EMPTY,
                dest_door_ref_id: 102, dest_pos: Vec3::ZERO, dest_rot: [0.; 3], dest_target: None,
                dest_cell_name: String::new(), open_sound_path: None, lock: None, owner_id: None,
            });
        }
        let leaf = SwingDoorInstance {
            refr_form_id: 102, base_id: base, name: String::new(), pos: Vec3::X, rot: [0.; 3],
            rot_z: 0., scale: 1., open_duration: 1., aabb: Aabb::EMPTY, open_sound_path: None,
            close_sound_path: None, lock: None, owner_id: None, is_open: false,
            open_progress: 0., parts: vec![],
        };
        scene.swing_doors.extend([leaf.clone(), leaf]);
        let mut state = RpgState::default();
        state.disabled_refs.insert(103);
        state.destroyed_refs.insert(104);
        let mut ai = RadiantAiState::default();
        let mut dir = ScriptDirector::new();
        dir.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.);
        dir.dispatch_menu_mode(1001, 0.03, &scene, &esm, &mut state, &mut ai, &mut [], Vec3::ZERO, 12.);
        for id in [101, 102] {
            assert_eq!(state.script_locals[&(id, 1)], id as f32);
            assert_eq!(state.script_locals[&(id, 2)], id as f32);
        }
        for (id, button) in [(101, 1), (102, 4)] {
            let action = dir.on_activate(id, base, PLAYER_REF_ID, &scene, &esm, &mut state,
                &mut ai, &mut [], Vec3::ZERO, 12.);
            assert!(action.activation_consumed);
            assert_eq!(dir.pop_pending_mesg(), Some(301));
            dir.notify_mesg_button(button);
            dir.step(0.01, 12., Vec3::ZERO, &scene, &esm, &mut state, &mut ai, &mut []);
            assert_eq!(state.script_locals[&(id, 3)], button as f32);
            assert_eq!(state.script_locals[&(203 - id, 3)], -1.);
            assert!(!dir.has_unconsumed_button_press());
        }
        let mut owners = vec![];
        ScriptDirector::extend_door_scripts(&mut owners, &scene, &esm, &state, BLOCK_GAME_MODE);
        assert_eq!(owners.iter().map(|v| v.0).collect::<Vec<_>>(), [101, 102]);
        for id in [103, 104, 105] {
            assert!(!state.script_locals.keys().any(|&(owner, _)| owner == id));
        }
    }

    #[test]
    fn two_placements_sharing_a_script_only_consume_their_own_button() {
        use crate::script::FN_GET_BUTTON_PRESSED;
        let (mut esm, mut scene) = empty_test_world();
        let bytecode = event_block(BLOCK_GAME_MODE, &[], &assign_call(b's', 2, FN_GET_BUTTON_PRESSED, &[]));
        esm.scripts.insert(201, ScriptRecord {
            form_id: 201, edid: String::new(), script_type: 0, ref_count: 0,
            compiled_size: bytecode.len() as u32, var_count: 1, bytecode, vars: vec![], refs: vec![],
        });
        for form_id in [101, 102] {
            scene.triggers.push(crate::scene::TriggerVolume {
                form_id, base_id: 200, edid: String::new(), base_edid: String::new(),
                script_id: 201, pos: Vec3::ZERO, rot: [0.0; 3], half_extents: [1.0; 3], prim_type: 1,
            });
        }
        let mut dir = ScriptDirector::new();
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::default();
        let mut report = ScriptExecReport::default();
        report.queued_messages.extend([(300, 102), (300, 101), (300, 999)]);
        dir.apply_report(report, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0,
            &mut DirectorTickOutput::default());
        for (button, first, second) in [(1, -1.0, 1.0), (0, 0.0, -1.0), (3, -1.0, -1.0)] {
            assert_eq!(dir.pop_pending_mesg(), Some(300));
            dir.notify_mesg_button(button);
            assert_eq!(dir.pop_pending_mesg(), None);
            dir.step(0.01, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
            assert_eq!(rpg.script_locals[&(101, 2)], first);
            assert_eq!(rpg.script_locals[&(102, 2)], second);
            assert!(!dir.has_unconsumed_button_press());
            assert_eq!(dir.message_source, None);
        }
    }

    #[test]
    fn terminal_activation_uses_actor_and_routes_button_to_one_placement() {
        use crate::script::{FN_ACTIVATE, FN_GET_BUTTON_PRESSED, FN_IS_ACTION_REF, FN_SHOW_MESSAGE};
        use openbryo_formats::esm::BaseObject;
        let (mut esm, mut scene) = empty_test_world();
        let term = test_terminal(0x3102);
        scene.terminals.extend([test_terminal(0x3101), term.clone(), test_terminal(0x3103)]);
        esm.base_objects.insert(term.base_id, BaseObject {
            form_id: term.base_id, sig: *b"TERM", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(0x3301), furn_marker_flags: 0,
        });
        let player = [1, 0, b'r', 1, 0];
        let activate = [
            assign_call(b's', 1, FN_IS_ACTION_REF, &player),
            statement(FN_SHOW_MESSAGE, &[1, 0, b'r', 2, 0]),
        ].concat();
        let game = assign_call(b's', 2, FN_GET_BUTTON_PRESSED, &[]);
        let bytecode = [
            event_block(BLOCK_ON_ACTIVATE, &player, &activate),
            event_block(BLOCK_GAME_MODE, &[], &game),
        ].concat();
        esm.scripts.insert(0x3301, ScriptRecord {
            form_id: 0x3301, edid: String::new(), script_type: 0, ref_count: 2,
            compiled_size: bytecode.len() as u32, var_count: 2, bytecode,
            vars: vec![], refs: vec![PLAYER_REF_ID, 0x4401],
        });
        let mut rpg = RpgState::default();
        rpg.disabled_refs.insert(0x3103);
        let mut ai = RadiantAiState::default();
        let mut dir = ScriptDirector::new();
        let other = dir.on_activate(term.form_id, term.base_id, 0x1234, &scene, &esm,
            &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(!other.activation_consumed && other.queued_messages.is_empty());
        let player = dir.on_activate(term.form_id, term.base_id, PLAYER_REF_ID, &scene, &esm,
            &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(player.activation_consumed);
        assert_eq!(rpg.script_locals[&(term.form_id, 1)], 1.0);
        assert_eq!(dir.pop_pending_mesg(), Some(0x4401));
        dir.notify_mesg_button(3);
        dir.step(0.01, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(rpg.script_locals[&(0x3101, 2)], -1.0);
        assert_eq!(rpg.script_locals[&(term.form_id, 2)], 3.0);
        assert!(!rpg.script_locals.contains_key(&(0x3103, 2)));
        assert!(!dir.has_unconsumed_button_press());
        let call = statement(FN_ACTIVATE, &[]);
        esm.scripts.get_mut(&0x3301).unwrap().bytecode = event_block(BLOCK_ON_ACTIVATE, &[], &call);
        let pass = dir.on_activate(term.form_id, term.base_id, PLAYER_REF_ID, &scene, &esm,
            &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(!pass.activation_consumed);
        assert_eq!(pass.blocks_executed, 1);
        assert!(dir.pending_terminal.is_none());
        esm.scripts.get_mut(&0x3301).unwrap().bytecode = event_block(BLOCK_GAME_MODE, &[], &call);
        dir.step(0.25, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(dir.pending_terminal, Some(term.form_id));
    }

    #[test]
    fn terminal_submenu_keeps_root_link_and_executes_only_visible_commands() {
        use crate::script::{FN_FORCE_TERMINAL_BACK, FN_GET_LINKED_REF, FN_SHOW_MESSAGE, FN_UNLOCK};
        use openbryo_formats::esm::{
            Condition, NoteRecord, TerminalMenuItem, TerminalRecord, CTDA_GET_ACTOR_VALUE,
            CTDA_GET_LOCKED, SCRV_REF_TAG,
        };
        let (mut esm, mut scene) = empty_test_world();
        scene.terminals.push(test_terminal(0x3101));
        let term = &scene.terminals[0];
        let linked = term.linked_ref_id.unwrap();
        let cond = |value: f32| Condition {
            operator: 0, comp_val: value, func_id: CTDA_GET_LOCKED,
            param1: 0, param2: 0, run_on: 4, reference: 0,
        };
        let skill = crate::rpg::Skill::Science;
        let science = Condition {
            operator: 0x60, comp_val: 80.0, func_id: CTDA_GET_ACTOR_VALUE,
            param1: skill.av_index(), param2: 0, run_on: 0, reference: 0,
        };
        let page = |form_id, items| TerminalRecord {
            form_id, edid: String::new(), full_name: String::new(), desc: format!("page {form_id}"),
            flags: 2, difficulty: 0, items,
        };
        esm.terminals.insert(term.base_id, page(term.base_id, vec![TerminalMenuItem {
            label: "Controls".into(), sub_menu_id: Some(0x2202), ..Default::default()
        }]));
        let bytecode = [
            assign_call(b'f', 1, FN_GET_LINKED_REF, &[]),
            vec![0x1c, 0, 1, 0], // OP_REF SCRV #1
            statement(FN_UNLOCK, &[0, 0]),
            statement(FN_SHOW_MESSAGE, &[1, 0, b'r', 2, 0]),
        ].concat();
        esm.terminals.insert(0x2202, page(0x2202, vec![
            TerminalMenuItem {
                label: "Exit".into(), conditions: vec![cond(0.0)],
                result_script: statement(FN_FORCE_TERMINAL_BACK, &[]).repeat(2), ..Default::default()
            },
            TerminalMenuItem {
                label: "A".into(), item_id: Some(0x5101), flags: 3,
                result_script: bytecode, result_refs: vec![SCRV_REF_TAG | 1, 0x4401],
                conditions: vec![cond(1.0), science], ..Default::default()
            },
        ]));
        esm.notes.insert(0x5101, NoteRecord {
            form_id: 0x5101, text: "Test note".into(), ..Default::default()
        });
        let mut rpg = RpgState::default();
        rpg.script_locals.insert((term.form_id, 1), 42.0);
        rpg.script_locals.insert((linked, 0xff04), 1.0);
        let mut ai = RadiantAiState::default();
        let mut dir = ScriptDirector::new();
        let mut session = TerminalHackSession::open(term, &esm, &rpg, scene.cell_form_id);
        let mut select = |session: &mut TerminalHackSession, rpg: &mut RpgState| {
            dir.activate_terminal_entry(session, &scene, &esm, rpg, &mut ai, &mut [], Vec3::ZERO, 12.0)
        };
        select(&mut session, &mut rpg).unwrap();
        assert_eq!(session.menu_id, 0x2202);
        assert!(session.entries.is_empty());
        rpg.skill_points_spent[skill.index()] = 100;
        session.refresh_menu(&esm, &rpg, scene.cell_form_id);
        assert_eq!(session.entry_indices, [1]);
        assert!(rpg.unlocked_refs.is_empty());
        let out = select(&mut session, &mut rpg).unwrap();
        assert_eq!(out.queued_messages, [0x4401]);
        assert!(rpg.unlocked_refs.contains(&linked));
        assert!(!rpg.unlocked_refs.contains(&term.form_id));
        assert_eq!(session.active_entry_body.as_deref(), Some("Test note"));
        assert!(rpg.notes.contains(&0x5101));
        assert_eq!(rpg.script_locals[&(term.form_id, 1)], 42.0);
        assert!(!rpg.script_ref_locals.contains_key(&(term.form_id, 1)));
        assert_eq!(session.entry_indices, [0]);
        let exit = select(&mut session, &mut rpg).unwrap();
        assert_eq!(exit.terminal_back_steps, 2);
        assert!(exit.unknown_opcodes.is_empty());
        // If the displayed row disappeared between drawing and confirmation, cancel this input.
        rpg.unlocked_refs.remove(&linked);
        rpg.script_locals.insert((linked, 0xff04), 1.0);
        assert!(select(&mut session, &mut rpg).is_none());
        assert_eq!(session.entry_indices, [1]);
        assert!(!rpg.unlocked_refs.contains(&linked));
        assert!(session.back(&esm, &rpg, scene.cell_form_id));
        assert_eq!(session.menu_id, term.base_id);
        assert!(!session.back(&esm, &rpg, scene.cell_form_id));
    }

    #[test]
    fn nonpersistent_trigger_locals_reset_on_cell_entry_but_persistent_ones_survive() {
        let (mut esm, mut scene) = empty_test_world();
        let transient = 0x7a01;
        let persistent = 0x7a02;
        let trigger = |form_id| crate::scene::TriggerVolume {
            form_id,
            base_id: 0x7b00,
            edid: String::new(),
            base_edid: String::new(),
            script_id: 0x7c00,
            pos: Vec3::ZERO,
            rot: [0.0; 3],
            half_extents: [64.0; 3],
            prim_type: 1,
        };
        scene.triggers.push(trigger(transient));
        scene.triggers.push(trigger(persistent));
        esm.persistent_positions.insert(persistent, [0.0; 3]);
        let mut rpg = RpgState::default();
        rpg.script_locals.insert((transient, 1), 1.0);
        rpg.script_locals.insert((persistent, 1), 1.0);
        rpg.script_ref_locals.insert((transient, 2), 0x1234);
        rpg.script_ref_locals.insert((persistent, 2), 0x5678);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = Vec::new();
        ScriptDirector::new().on_enter_cell(
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        assert!(!rpg.script_locals.contains_key(&(transient, 1)));
        assert!(!rpg.script_ref_locals.contains_key(&(transient, 2)));
        assert_eq!(rpg.script_locals.get(&(persistent, 1)), Some(&1.0));
        assert_eq!(rpg.script_ref_locals.get(&(persistent, 2)), Some(&0x5678));
    }

    #[test]
    fn unread_mesg_button_clears_after_one_gamemode_tick_and_speech_extends() {
        let (esm, scene) = empty_test_world();
        let mut rpg = RpgState::default();
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut runtimes = Vec::new();
        let mut dir = ScriptDirector::new();

        dir.notify_mesg_button(0);
        assert!(dir.has_unconsumed_button_press());
        let _ = dir.step(
            0.016,
            12.0,
            Vec3::ZERO,
            &scene,
            &esm,
            &mut rpg,
            &mut radiant,
            &mut runtimes,
        );
        assert!(
            !dir.has_unconsumed_button_press(),
            "unread 1-button MessageBox press must expire after the primed GameMode tick"
        );

        dir.current_scene_line = Some(ActiveSceneLine {
            kind: SayKind::SayTo,
            speaker_ref_id: 0x104C0F,
            speaker_base_id: 0x104C0C,
            speaker_name: "Doc".into(),
            target_ref_id: Some(PLAYER_REF_ID),
            topic_id: 0x1,
            info_form_id: 0x104BEE,
            response_num: 1,
            quest_edid: "VCG01".into(),
            voice_type: Some("MaleUniqueDocMitchell".into()),
            text: "醒了。".into(),
            remaining_responses: VecDeque::new(),
            is_say_once: true,
            begin_scripts: Vec::new(),
            end_scripts: Vec::new(),
            linked_topics: Vec::new(),
            started: true,
            elapsed_secs: 0.0,
            duration_secs: 1.8,
        });
        assert!((dir.extend_current_speech_duration(0x104BEE, 1, 5.5) - 5.5).abs() < 1e-4);
        assert!((dir.extend_current_speech_duration(0x104BEE, 1, 2.0) - 5.5).abs() < 1e-4);
        assert!((dir.extend_current_speech_duration(0x999999, 1, 9.0) - 9.0).abs() < 1e-4);
        assert!((dir.current_scene_line.as_ref().unwrap().duration_secs - 5.5).abs() < 1e-4);
    }

    #[test]
    fn fast_travel_resets_on_interior_exit_unless_keep_on_cell_change_is_set() {
        let (esm, base_scene) = empty_test_world();
        let mut interior = base_scene.clone();
        interior.is_interior = true;
        let mut exterior = base_scene;
        exterior.is_interior = false;

        let mut rpg = RpgState::default();
        let mut radiant = RadiantAiState::new(&interior, &esm);
        let mut runtimes = Vec::new();
        let mut dir = ScriptDirector::new();

        // Direct load into exterior (e.g., save restore) must preserve fast_travel_enabled=false.
        rpg.fast_travel_enabled = false;
        rpg.fast_travel_persist_cell_change = false;
        dir.on_enter_cell(&exterior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(!rpg.fast_travel_enabled, "initial exterior load must preserve saved flag");

        // Interior -> interior keeps fast travel disabled (e.g., HiddenValley02 -> Bunker1).
        dir.on_enter_cell(&interior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        dir.on_enter_cell(&interior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(!rpg.fast_travel_enabled, "interior->interior must keep fast travel disabled");

        // Interior -> exterior with keepOnCellChange=false resets fast travel to enabled.
        dir.on_enter_cell(&exterior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(rpg.fast_travel_enabled, "interior->exterior must restore fast travel by default");

        // Interior -> exterior with keepOnCellChange=true (EnableFastTravel 0 0 1) keeps it disabled.
        dir.on_enter_cell(&interior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        rpg.fast_travel_enabled = false;
        rpg.fast_travel_persist_cell_change = true;
        dir.on_enter_cell(&exterior, &esm, &mut rpg, &mut radiant, &mut runtimes, Vec3::ZERO, 12.0);
        assert!(!rpg.fast_travel_enabled, "keepOnCellChange=true must survive interior exit");
    }

    #[test]
    fn script_start_conversation_player_with_topic_opens_interactive_dialogue() {
        const ACTOR: u32 = 0x0013_721F;
        const BASE: u32 = 0x0013_721E;
        const MORNING_DIAL: u32 = 0x0014_4693;
        const REPLY_DIAL: u32 = 0x0014_468D;
        const MORNING_INFO: u32 = 0x0014_469C;
        const REPLY_INFO: u32 = 0x0014_469A;

        let mut db = DialogueDatabase::default();
        db.topics.insert(
            MORNING_DIAL,
            DialogueTopic {
                form_id: MORNING_DIAL,
                edid: "MorningTopic".into(),
                full_name: "<Morning>".into(),
                dialogue_type: 0,
                flags: 0,
            },
        );
        db.topics.insert(
            REPLY_DIAL,
            DialogueTopic {
                form_id: REPLY_DIAL,
                edid: "MorningReply".into(),
                full_name: "I'm ready.".into(),
                dialogue_type: 0,
                flags: 0,
            },
        );
        db.infos.push(DialogueInfo {
            form_id: MORNING_INFO,
            dial_id: MORNING_DIAL,
            quest_id: 0,
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["Glad you could join us.".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: vec![],
            linked_topics: vec![REPLY_DIAL],
            follow_up_infos: vec![],
            add_topics: vec![],
            speaker_id: Some(BASE),
            result_scripts: vec![],
            end_scripts: vec![],
        });
        db.infos.push(DialogueInfo {
            form_id: REPLY_INFO,
            dial_id: REPLY_DIAL,
            quest_id: 0,
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["Meet me outside on the observation deck.".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: vec![],
            linked_topics: vec![],
            follow_up_infos: vec![],
            add_topics: vec![],
            speaker_id: Some(BASE),
            result_scripts: vec![],
            end_scripts: vec![],
        });
        db.topic_infos.insert(MORNING_DIAL, vec![0]);
        db.topic_infos.insert(REPLY_DIAL, vec![1]);
        db.speaker_infos.insert(BASE, vec![0, 1]);

        let esm = crate::rpg::test_dialogue_esm(db);
        let (_, mut scene) = empty_test_world();
        scene.actors.push(make_actor(ACTOR, BASE, "Ranger Grant", Vec3::ZERO));
        let mut rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();

        let mut report = ScriptExecReport::default();
        report.say_requests.push(SayRequest {
            kind: SayKind::StartConversation,
            speaker_ref_id: ACTOR,
            target_ref_id: Some(PLAYER_REF_ID),
            topic_id: MORNING_DIAL,
        });
        let out = dir.ingest_external_report(
            report,
            &scene,
            &esm,
            &mut rpg,
            &mut ai,
            &mut runtimes,
            Vec3::ZERO,
            5.0,
        );
        assert!(
            dir.scene_queue.is_empty(),
            "Actor.StartConversation Player, <Topic> must not play as a non-interactive subtitle"
        );
        assert_eq!(out.force_greet_refs, vec![ACTOR]);
        assert_eq!(dir.pending_force_greets, VecDeque::from([ACTOR]));

        let (idx, session, _) = dir
            .take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut runtimes, Vec3::ZERO, 5.0)
            .expect("interactive dialogue session must open on the requested topic");
        assert_eq!(idx, 0);
        assert_eq!(session.current_info_id, Some(MORNING_INFO));
        assert!(
            session.choices.iter().any(|c| c.dial_id == REPLY_DIAL && c.info_form_id == Some(REPLY_INFO)),
            "requested topic's linked choices must be offered interactively"
        );
    }

    #[test]
    fn finite_object_play_group_clears_is_anim_playing_after_duration() {
        use crate::scene::ActivatorInstance;
        use crate::{AlphaMode, MaterialProps, MeshBatch};
        use openbryo_formats::esm::{BaseObject, ScriptRecord};
        use openbryo_formats::kf::KfClip;
        use openbryo_formats::math::{Aabb, Transform};
        use openbryo_formats::nif::motion::{MotionBinding, MotionNode, ObjectRig};
        use std::sync::Arc;

        const ACTI_REF: u32 = 0x12fccd;
        const ACTI_BASE: u32 = 0x130c72;
        const SCRIPT_ID: u32 = 0x130c73;

        let (mut esm, mut scene) = empty_test_world();
        esm.base_objects.insert(
            ACTI_BASE,
            BaseObject {
                form_id: ACTI_BASE,
                sig: *b"ACTI",
                edid: "Vertibird".into(),
                full_name: "Presidential Vertibird".into(),
                desc: String::new(),
                model: Some("meshes/vehicles/bf1anim01.nif".into()),
                alt_textures: vec![],
                open_sound_id: None,
                close_sound_id: None,
                script_id: Some(SCRIPT_ID),
                furn_marker_flags: 0,
            },
        );
        // Minimal GameMode block calling PlayGroup Right (group 6) on self.
        let game = event_block(
            BLOCK_GAME_MODE,
            &[],
            &statement(crate::script::FN_PLAY_GROUP, &[6, 0, 0, 0]),
        );
        esm.scripts.insert(
            SCRIPT_ID,
            ScriptRecord {
                form_id: SCRIPT_ID,
                edid: "VertibirdScript".into(),
                script_type: 0,
                ref_count: 0,
                compiled_size: game.len() as u32,
                var_count: 0,
                bytecode: game,
                vars: vec![],
                refs: vec![],
            },
        );
        scene.activators.push(ActivatorInstance {
            form_id: ACTI_REF,
            base_id: ACTI_BASE,
            edid: "Vertibird".into(),
            name: "Presidential Vertibird".into(),
            pos: Vec3::ZERO,
            aabb: Aabb::EMPTY,
            is_radio: false,
            radio_starts_on: false,
        });
        let rig = Arc::new(ObjectRig {
            nodes: vec![MotionNode {
                name: "root".into(),
                parent: None,
                bind: Transform::IDENTITY,
            }],
            clips: vec![KfClip {
                name: "Right".into(),
                duration: 0.2,
                cycle_type: 2, // CYCLE_CLAMP
                frequency: 1.0,
                weight: 1.0,
                accum_root: None,
                text_keys: vec![],
                tracks: HashMap::new(),
            }],
        });
        let mut mat = MaterialProps::default();
        mat.visibility_ref = ACTI_REF;
        mat.motion = Some(Box::new(MotionBinding {
            rig,
            node: 0,
            placement: Transform::IDENTITY,
        }));
        scene.batches.push(MeshBatch {
            texture_path: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            material: mat,
            vertices: vec![],
            indices: vec![],
            aabb: Aabb::EMPTY,
            layer: 0,
            max_draw_dist: 0.0,
        });

        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::default();
        let mut rpg = RpgState::default();
        let mut rep = ScriptExecReport::default();
        rpg.actor_anim_groups.insert(ACTI_REF, 6);
        rep.play_anim_groups.push((ACTI_REF, 6));
        dir.ingest_external_report(rep, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert_eq!(dir.object_groups.get(&ACTI_REF), Some(&(6, 0.0)));
        assert_eq!(rpg.actor_anim_groups.get(&ACTI_REF), Some(&6));

        // Still playing at 0.10s (< 0.20s)
        dir.step(0.10, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert_eq!(rpg.actor_anim_groups.get(&ACTI_REF), Some(&6));

        // Finished at 0.22s (>= 0.20s, before any new GameMode PlayGroup):
        // IsAnimPlaying clears while object_groups stays clamped.
        dir.step(0.12, 12.0, Vec3::ZERO, &scene, &esm, &mut rpg, &mut ai, &mut []);
        assert!(
            !rpg.actor_anim_groups.contains_key(&ACTI_REF),
            "finite CYCLE_CLAMP clip must clear IsAnimPlaying once elapsed >= duration"
        );
        assert!(
            dir.object_groups.get(&ACTI_REF).is_some_and(|&(g, t)| g == 6 && t >= 0.2),
            "object_groups must retain clamped pose after clip completes"
        );

        // Same-worldspace portal reload (e.g., Visitor Center roof ladder) keeps
        // the animated activator's PlayGroup pose while entering a cell without it drops it.
        dir.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(
            dir.object_groups.contains_key(&ACTI_REF),
            "on_enter_cell must retain object_groups when activator remains present & enabled"
        );
        let (_, other_cell) = empty_test_world();
        dir.on_enter_cell(&other_cell, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(
            !dir.object_groups.contains_key(&ACTI_REF),
            "on_enter_cell must drop object_groups when entering a cell without that activator"
        );
    }

    #[test]
    fn silent_say_to_still_fires_say_to_done_to_advance_slideshow() {
        use crate::script::{FN_EXIT_GAME, FN_SAY_TO};
        let (_, mut scene) = empty_test_world();
        let mut db = DialogueDatabase::default();
        // Topics 71 and 73 have audible INFOs; topic 72 has zero matching INFOs
        // (like `VEndingFollowers` when Julie is alive on the Mr. House route).
        for (idx, topic_id) in [71u32, 73u32].into_iter().enumerate() {
            db.topic_infos.insert(topic_id, vec![idx]);
            db.infos.push(DialogueInfo {
                form_id: topic_id + 100,
                dial_id: topic_id,
                quest_id: 0,
                flags: 0,
                prev_info_id: None,
                prompt_override: None,
                responses: vec![format!("Slide {topic_id}")],
                response_numbers: vec![1],
                response_sound_id: None,
                conditions: vec![],
                linked_topics: vec![],
                follow_up_infos: vec![],
                add_topics: vec![],
                speaker_id: Some(503),
                result_scripts: vec![],
                end_scripts: vec![],
            });
        }
        let mut esm = crate::rpg::test_dialogue_esm(db);
        let mut npc = crate::combat::test_support::npc(503, &[], 0, false, None);
        npc.script_id = Some(601);
        esm.npcs.insert(503, npc);
        let narrator = 0x0300_0201;
        scene
            .actors
            .push(make_actor(narrator, 503, "Narrator", Vec3::ZERO));

        let say_to = |slot| statement(FN_SAY_TO, &[3, 0, b'r', 1, 0, b'r', slot, 0, b'n', 1, 0, 0, 0]);
        let exit_game = statement(FN_EXIT_GAME, &[0, 0]);
        let bytecode = [
            event_block(BLOCK_SAY_TO_DONE, &[1, 0, b'r', 2, 0], &say_to(3)),
            event_block(BLOCK_SAY_TO_DONE, &[1, 0, b'r', 3, 0], &say_to(4)),
            event_block(BLOCK_SAY_TO_DONE, &[1, 0, b'r', 4, 0], &exit_game),
        ]
        .concat();
        esm.scripts.insert(
            601,
            ScriptRecord {
                form_id: 601,
                edid: "NarratorScript".into(),
                script_type: 0,
                ref_count: 4,
                compiled_size: bytecode.len() as u32,
                var_count: 0,
                bytecode,
                vars: vec![],
                refs: vec![PLAYER_REF_ID, 71, 72, 73],
            },
        );

        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();

        assert!(dir.enqueue_say_request(
            SayRequest {
                kind: SayKind::SayTo,
                speaker_ref_id: narrator,
                target_ref_id: Some(PLAYER_REF_ID),
                topic_id: 71,
            },
            &scene,
            &esm,
            &rpg,
        ));

        let mut spoken = Vec::new();
        let mut exited = false;
        for _ in 0..100 {
            let out = dir.step(0.1, 12.0, Vec3::X, &scene, &esm, &mut rpg, &mut ai, &mut live);
            for speech in out.speech_starts {
                spoken.push(speech.topic_id);
                dir.sync_speech_audio(speech.info_form_id, speech.response_num, 0.3);
            }
            if out.request_exit_game {
                exited = true;
                break;
            }
        }
        assert_eq!(spoken, vec![71, 73]);
        assert!(exited, "silent middle SayTo (72) must fire SayToDone and reach conclusion");
    }

    #[test]
    fn swapping_disguise_armor_runs_on_unequip_and_clears_faction_membership() {
        use crate::script::{FN_ADD_TO_FACTION, FN_REMOVE_FROM_FACTION};
        use openbryo_formats::esm::ArmorRecord;

        let (mut esm, scene) = empty_test_world();
        let disguise_id = 0x000E_E692;
        let plain_id = 0x0002_0420;
        let enemy_fac = 0x0013_E401;
        let script_id = 0x0013_E402;
        let make_armor = |form_id: u32, edid: &str, script_id: Option<u32>| ArmorRecord {
            form_id,
            edid: edid.into(),
            full_name: edid.into(),
            biped_flags: 0x04,
            male_model: None,
            female_model: None,
            world_model: None,
            male_alt_textures: Vec::new(),
            female_alt_textures: Vec::new(),
            value: 50,
            health: 100,
            weight: 10.0,
            ar: 10,
            dt: 10.0,
            enchantment_id: None,
            repair_list_id: None,
            script_id,
            biped_model_list_id: None,
        };
        esm.armors.insert(disguise_id, make_armor(disguise_id, "NCRTrooperArmor", Some(script_id)));
        esm.armors.insert(plain_id, make_armor(plain_id, "CombatArmor", None));
        esm.base_objects.insert(
            disguise_id,
            openbryo_formats::esm::BaseObject {
                form_id: disguise_id,
                sig: *b"ARMO",
                edid: "NCRTrooperArmor".into(),
                full_name: "NCR Trooper Armor".into(),
                desc: String::new(),
                model: None,
                alt_textures: Vec::new(),
                open_sound_id: None,
                close_sound_id: None,
                script_id: Some(script_id),
                furn_marker_flags: 0,
            },
        );

        let ref_call = |target_slot: u8, op: u16, payload: &[u8]| {
            let mut out = vec![0x1c, 0x00, target_slot, 0x00];
            out.extend_from_slice(&statement(op, payload));
            out
        };
        let add_fac = ref_call(1, FN_ADD_TO_FACTION, &[2, 0, b'r', 2, 0, b'n', 0, 0, 0, 0]);
        let rem_fac = ref_call(1, FN_REMOVE_FROM_FACTION, &[1, 0, b'r', 2, 0]);
        let bytecode = [
            event_block(BLOCK_ON_EQUIP, &[], &add_fac),
            event_block(BLOCK_ON_UNEQUIP, &[], &rem_fac),
        ]
        .concat();
        esm.scripts.insert(
            script_id,
            ScriptRecord {
                form_id: script_id,
                edid: "DisguiseArmorScript".into(),
                script_type: 0,
                ref_count: 2,
                compiled_size: bytecode.len() as u32,
                var_count: 0,
                bytecode,
                vars: vec![],
                refs: vec![PLAYER_REF_ID, enemy_fac],
            },
        );

        let mut rpg = RpgState::default();
        rpg.add_item(&esm, disguise_id, 1);
        rpg.add_item(&esm, plain_id, 1);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();

        let _ = rpg.equip_or_use(&esm, disguise_id);
        let _ = dir.on_item_equip(disguise_id, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(
            rpg.faction_runtime.player_factions(PLAYER_REF_ID).iter().any(|&(f, _)| f == enemy_fac),
            "equipping disguise armor must add disguise enemy faction"
        );

        let prev_armor = rpg.equipped_armor;
        let _ = rpg.equip_or_use(&esm, plain_id);
        assert_eq!(rpg.equipped_armor, Some(plain_id));
        if let Some(old) = prev_armor.filter(|&id| id != plain_id) {
            let _ = dir.on_item_unequip(old, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        }
        let _ = dir.on_item_equip(plain_id, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut ai, &mut [], Vec3::ZERO, 12.0);
        assert!(
            !rpg.faction_runtime.player_factions(PLAYER_REF_ID).iter().any(|&(f, _)| f == enemy_fac),
            "swapping off disguise armor must run OnUnequip and clear disguise enemy faction"
        );
    }

    #[test]
    fn multi_block_on_activate_start_conversation_consumes_default_activation() {
        use crate::script::{FN_ACTIVATE, FN_START_CONVERSATION};
        use openbryo_formats::esm::{DialogueDatabase, DialogueInfo, DialogueTopic};

        const ACTOR_REF: u32 = 0x0013_7A9D;
        const ACTOR_BASE: u32 = 0x0013_00AA;
        const SCRIPT_ID: u32 = 0x0014_3E27;
        const CONGRATS_DIAL: u32 = 0x0014_C5EB;
        const CONGRATS_INFO: u32 = 0x0014_C60F;

        let mut db = DialogueDatabase::default();
        db.topics.insert(
            CONGRATS_DIAL,
            DialogueTopic {
                form_id: CONGRATS_DIAL,
                edid: "VHDLegateCongratulatesYou".into(),
                full_name: "VHDLegateCongratulatesYou".into(),
                dialogue_type: 0,
                flags: 0,
            },
        );
        db.infos.push(DialogueInfo {
            form_id: CONGRATS_INFO,
            dial_id: CONGRATS_DIAL,
            quest_id: 0,
            flags: 0,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["The Legion will swell.".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: vec![],
            linked_topics: vec![],
            follow_up_infos: vec![],
            add_topics: vec![],
            speaker_id: Some(ACTOR_BASE),
            result_scripts: vec![],
            end_scripts: vec![],
        });
        db.topic_infos.insert(CONGRATS_DIAL, vec![0]);
        db.speaker_infos.insert(ACTOR_BASE, vec![0]);

        let mut esm = crate::rpg::test_dialogue_esm(db);
        esm.base_objects.insert(
            ACTOR_BASE,
            openbryo_formats::esm::BaseObject {
                form_id: ACTOR_BASE,
                sig: *b"NPC_",
                edid: "VHDLegionLegateLanius".into(),
                full_name: "Legate Lanius".into(),
                desc: String::new(),
                model: None,
                alt_textures: Vec::new(),
                open_sound_id: None,
                close_sound_id: None,
                script_id: Some(SCRIPT_ID),
                furn_marker_flags: 0,
            },
        );
        // Two Begin OnActivate blocks, matching VLegateScript:
        // Block 1 runs Activate (default), Block 2 runs StartConversation Player <Topic>.
        let block1 = event_block(BLOCK_ON_ACTIVATE, &[], &statement(FN_ACTIVATE, &[0, 0]));
        let block2 = event_block(
            BLOCK_ON_ACTIVATE,
            &[],
            &statement(FN_START_CONVERSATION, &[2, 0, b'r', 1, 0, b'r', 2, 0]),
        );
        let bytecode = [block1, block2].concat();
        esm.scripts.insert(
            SCRIPT_ID,
            ScriptRecord {
                form_id: SCRIPT_ID,
                edid: "VLegateScript".into(),
                script_type: 0,
                ref_count: 2,
                compiled_size: bytecode.len() as u32,
                var_count: 0,
                bytecode,
                vars: vec![],
                refs: vec![PLAYER_REF_ID, CONGRATS_DIAL],
            },
        );

        let (_, mut scene) = empty_test_world();
        scene.actors.push(make_actor(ACTOR_REF, ACTOR_BASE, "Legate Lanius", Vec3::new(0.0, 100.0, 0.0)));
        let mut rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();

        let out = dir.on_activate(
            ACTOR_REF,
            ACTOR_BASE,
            PLAYER_REF_ID,
            &scene,
            &esm,
            &mut rpg,
            &mut ai,
            &mut runtimes,
            Vec3::ZERO,
            12.0,
        );
        assert!(
            out.activation_consumed,
            "StartConversation on activated actor must consume default generic GREETING"
        );
        let (_, sess, _) = dir
            .take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut runtimes, Vec3::ZERO, 12.0)
            .expect("scripted StartConversation topic must open via take_force_greet_dialogue");
        assert_eq!(sess.current_info_id, Some(CONGRATS_INFO));
    }

    #[test]
    fn scriptless_pld2_dialogue_volume_triggers_force_greet_when_both_actors_inside() {
        use crate::radiant::{dialogue_range_for_package, player_dialogue_area};
        use openbryo_formats::esm::{
            PackageLocation, PackageRecord, PackageTarget, PACK_TYPE_DIALOGUE,
        };

        let (mut esm, mut scene) = empty_test_world();
        let rpg = RpgState::default();
        let pack = PackageRecord {
            form_id: 0x0014_C63B,
            edid: "VHDLegionOliverFightLegateWalkOut".into(),
            package_type: PACK_TYPE_DIALOGUE,
            flags: 0,
            schedule: Default::default(),
            location: Some(PackageLocation {
                loc_type: 0,
                loc_id: 0x0014_C62E,
                radius: 0,
            }),
            target: Some(PackageTarget {
                target_type: 0,
                target_id: PLAYER_REF_ID,
                count_or_dist: 0,
            }),
            conditions: vec![],
            on_begin_script: None,
            on_end_script: None,
            on_change_script: None,
        };
        esm.dialogue_target_locations.insert(
            pack.form_id,
            PackageLocation {
                loc_type: 0,
                loc_id: 0x0014_C652,
                radius: 0,
            },
        );
        // Scriptless XPRM dialogue volume (matches VHDLegionLegateFinalTalkTrigger in PowerPlant04).
        scene.triggers.push(TriggerVolume {
            form_id: 0x0014_C652,
            base_id: 0x0014_C651,
            edid: String::new(),
            base_edid: "VHDLegionLegateFinalTalkTrigger".into(),
            script_id: 0,
            pos: Vec3::new(5536.0, -12976.0, 11072.0),
            rot: [0.0; 3],
            half_extents: [224.0, 208.0, 240.0],
            prim_type: 1,
        });
        let speaker = Vec3::new(5536.0, -12816.0, 10880.0);
        let player_in = Vec3::new(5541.1, -13175.6, 10880.0);
        let player_out = Vec3::new(5541.1, -13400.0, 10880.0);

        assert_eq!(
            player_dialogue_area(&pack, &scene, &esm, &rpg, player_out),
            Some(false)
        );
        assert_eq!(
            player_dialogue_area(&pack, &scene, &esm, &rpg, player_in),
            Some(true)
        );
        let dist_in = player_in.sub(speaker).length();
        assert!(dist_in > 350.0);
        assert!(
            dialogue_range_for_package(&pack, 0, speaker, player_in, &scene, &esm, &rpg) >= dist_in,
            "both actors inside pure spatial PLD2 dialogue volume must satisfy range"
        );
        assert_eq!(
            dialogue_range_for_package(&pack, 0, speaker, player_out, &scene, &esm, &rpg),
            220.0,
            "player outside PLD2 volume keeps default 220u range"
        );
        // Scriptless PLD2 zones with an explicit non-zero PTDT distance (e.g. HVRanger)
        // must keep ordinary ForceGreet approach rules rather than gating on the box.
        let mut sized_pack = pack;
        sized_pack.target.as_mut().unwrap().count_or_dist = 500;
        assert_eq!(
            player_dialogue_area(&sized_pack, &scene, &esm, &rpg, player_out),
            None
        );
    }
}
