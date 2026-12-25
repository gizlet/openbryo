//! Milestone M12: data-driven faction / combat-reaction model.
//!
//! Hostility between two actors is derived exclusively from ESM data plus runtime script state:
//! - `NPC_`/`CREA` `SNAM` faction memberships (following `TPLT` when `Use Factions` is set),
//! - runtime `AddToFaction` / `SetFactionRank` / `RemoveFromFaction` / `RemoveFromAllFactions`,
//! - `FACT::XNAM` inter-faction combat reactions (`0=Neutral, 1=Enemy, 2=Ally, 3=Friend`),
//! - runtime `SetEnemy` / `SetAlly` / `SetFactionReaction` overrides (directional),
//! - `SetPCEnemyOfFaction` / `SendAssaultAlarm` (`pc_enemy_factions`),
//! - `AIDT` aggression (`0=Unaggressive, 1=Aggressive, 2=Very Aggressive, 3=Frenzied`).
//!
//! Combat relationships are directional, including a faction's own `XNAM`.
//! Use the most favourable declared pair (`Ally > Friend > Enemy > Neutral`).
//! Shared membership without a self row is an implicit alliance only when
//! scripts have not specified a reaction between these actors' factions.

use std::collections::{HashMap, HashSet};

use crate::esm::{EsmIndex, AGGRESSION_AGGRESSIVE, AGGRESSION_FRENZIED, AGGRESSION_VERY_AGGRESSIVE};

/// `PlayerFaction` (`FalloutNV.esm` `0x0001B2A4`): the player is always a member.
pub const PLAYER_FACTION_ID: u32 = 0x0001_B2A4;

pub const REACTION_NEUTRAL: u8 = 0;
pub const REACTION_ENEMY: u8 = 1;
pub const REACTION_ALLY: u8 = 2;
pub const REACTION_FRIEND: u8 = 3;

/// Actor activity sampled by the director. The speaker set is also populated by
/// the combat-only snapshot builder, which has no access to script events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneActivity {
    pub speakers: HashSet<u32>,
    /// (placed talking activator, actor reference) while a proxy dialogue is open.
    pub proxy_speech: Option<(u32, u32)>,
    /// Shared across dialogue candidates. None until the director samples the scene.
    pub frame: Option<std::sync::Arc<ConditionFrame>>,
}

impl FromIterator<u32> for SceneActivity {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> Self {
        Self { speakers: iter.into_iter().collect(), ..Default::default() }
    }
}

impl SceneActivity {
    pub fn is_talking(&self, reference: u32) -> bool {
        self.speakers.contains(&reference)
            || self.proxy_speech.is_some_and(|(device, actor)| device == reference || actor == reference)
    }
}

impl std::ops::Deref for SceneActivity {
    type Target = HashSet<u32>;
    fn deref(&self) -> &Self::Target {
        &self.speakers
    }
}

impl std::ops::DerefMut for SceneActivity {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.speakers
    }
}

/// A dialogue page or a scripted line. Response numbers may have gaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpokenResponse {
    pub speaker: u32,
    pub target: Option<u32>,
    pub topic: u32,
    pub info: u32,
    pub number: u8,
}

/// Supplemental, transient CTDA input. No save slots or FormIDs encoded as floats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConditionFrame {
    pub actors: HashMap<u32, ActorActivity>,
    pub first_person: Option<bool>,
    pub raining: Option<bool>,
    /// Current use events expire when the director replaces the scene snapshot.
    pub item_uses: HashMap<u32, ItemUse>,
    pub active_menu: Option<u32>,
    pub speech: Option<SpokenResponse>,
    /// Runtime map marker visibility (1 visible, 2 discovered).
    pub map_markers: HashMap<u32, u8>,
    pub effects: Vec<ActiveConditionEffect>,
    pub destruction_stages: HashMap<u32, u8>,
    pub casino_stages: HashMap<u32, u8>,
    pub linked_refs: HashMap<u32, u32>,
    /// An entry with no owner is distinct from an unsampled reference.
    pub owners: HashMap<u32, Option<u32>>,
    /// Scene and spawned references outside the actor, lock and ownership tables.
    pub other_refs: HashSet<u32>,
    /// Moved actors and loaded activators whose placement can differ from their ESM record.
    pub locations: HashMap<u32, crate::location::ReferenceLocation>,
    /// Companions, teammates and followers as identified by the combat system.
    pub player_allies: HashSet<u32>,
    /// Active warning number by witness. Absence means no alarm was sampled.
    pub trespass_warnings: HashMap<u32, u32>,
    pub player_trespassing: Option<bool>,
    pub vats: Option<VatsConditionState>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActorActivity {
    pub moving: Option<bool>,
    pub running: Option<bool>,
    pub swimming: Option<bool>,
    pub planted_explosive: Option<bool>,
    /// Live WATR contact rate, not the cumulative RadiationRads actor value.
    pub radiation_rate: Option<f32>,
    pub anim_action: Option<u8>,
    /// World-space facing, including the skeleton's local forward axis.
    pub forward_xy: Option<[f32; 2]>,
    /// Signs of the actor root's forward/left projections on world up.
    /// Absent if no tipped pose has been sampled or the axis is horizontal.
    pub facing_up: Option<bool>,
    pub left_up: Option<bool>,
    pub scale: Option<f32>,
    pub fleeing: bool,
    pub finished_package: Option<u32>,
    pub idle_playing: bool,
    pub last_idle: Option<u32>,
    pub furniture_ref: Option<u32>,
    pub furniture_base: Option<u32>,
    pub furniture_marker: Option<u8>,
    /// Body part enum (BPTD), not the engine's compact limb index.
    pub hit_location: Option<i32>,
    pub friend_hits: u32,
    pub attacker: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemUse {
    pub base: u32,
    /// Placed reference verified against the current scene at activation.
    pub activation_ref: Option<u32>,
    pub activated: bool,
    pub added_lists: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveConditionEffect {
    pub target: u32,
    pub source: u32,
    pub effect: u32,
}

/// Only facts known for the particular queued/resolved VATS attack may be supplied.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VatsConditionState {
    pub weapon: Option<u32>,
    pub target_base: Option<u32>,
    pub target_ref: Option<u32>,
    pub target_height: Option<f32>,
    pub distance: Option<f32>,
    pub target_part_av: Option<u32>,
    pub action: Option<u32>,
    pub success: Option<bool>,
    pub critical: Option<bool>,
    pub fatal: Option<bool>,
    pub exploded: Option<bool>,
    pub dismembered: Option<bool>,
    pub crippled: Option<bool>,
}

/// Runtime faction state mutated by scripts (persisted in `SaveData`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FactionRuntime {
    /// Directional `(from_faction, to_faction) -> combat reaction` overrides.
    pub reaction_overrides: HashMap<(u32, u32), u8>,
    /// Runtime membership edits per reference: `(faction, rank)` where `rank < 0` removes.
    pub memberships: HashMap<u32, Vec<(u32, i8)>>,
    /// References that ran `RemoveFromAllFactions` (base `SNAM` memberships are dropped).
    pub cleared: HashSet<u32>,
    /// `SetFactionReaction` disposition modifiers `(from, to) -> modifier` (`GetFactionReaction`).
    pub modifier_overrides: HashMap<(u32, u32), i32>,
}

impl FactionRuntime {
    /// Record `AddToFaction` / `SetFactionRank` (`Some(rank >= 0)`) or `RemoveFromFaction` (`None`).
    pub fn set_membership(&mut self, ref_id: u32, faction: u32, rank: Option<i8>) {
        if faction == 0 {
            return;
        }
        let r = rank.filter(|&r| r >= 0).unwrap_or(-1);
        let list = self.memberships.entry(ref_id).or_default();
        if let Some(e) = list.iter_mut().find(|(f, _)| *f == faction) {
            e.1 = r;
        } else {
            list.push((faction, r));
        }
    }

    /// `RemoveFromAllFactions`.
    pub fn clear_all(&mut self, ref_id: u32) {
        self.memberships.remove(&ref_id);
        self.cleared.insert(ref_id);
    }

    /// Effective memberships (`rank >= 0`) of `ref_id` given its base `SNAM` list.
    pub fn effective_factions(&self, ref_id: u32, base: &[(u32, i8)]) -> Vec<(u32, i8)> {
        let mut out: Vec<(u32, i8)> = if self.cleared.contains(&ref_id) {
            Vec::new()
        } else {
            base.iter().copied().filter(|&(f, r)| f != 0 && r >= 0).collect()
        };
        if let Some(edits) = self.memberships.get(&ref_id) {
            for &(f, r) in edits {
                out.retain(|&(of, _)| of != f);
                if r >= 0 {
                    out.push((f, r));
                }
            }
        }
        out
    }

    /// Player memberships: `PlayerFaction` plus runtime edits on the player reference.
    pub fn player_factions(&self, player_ref: u32) -> Vec<(u32, i8)> {
        self.effective_factions(player_ref, &[(PLAYER_FACTION_ID, 0)])
    }

    /// Resolve a script or condition query against the same memberships as combat.
    /// Edits have full form IDs. Only consult legacy local slots when an unrelated
    /// faction's edit did not reuse the same short slot.
    pub fn rank_for_query(
        &self,
        actor: u32,
        faction: u32,
        locals: &HashMap<(u32, u16), f32>,
        memberships: &[(u32, i8)],
    ) -> i8 {
        use crate::esm::{effective_faction_rank, faction_local_slot};
        if faction == 0 {
            return -1;
        }
        let edits = self.memberships.get(&actor).map(Vec::as_slice).unwrap_or_default();
        if let Some(&(_, rank)) = edits.iter().find(|&&(id, _)| id == faction) {
            return rank;
        }
        if self.cleared.contains(&actor) {
            return -1;
        }
        if edits.iter().any(|&(id, _)| faction_local_slot(id) == faction_local_slot(faction)) {
            return memberships.iter().find(|&&(id, _)| id == faction).map_or(-1, |&(_, rank)| rank);
        }
        effective_faction_rank(actor, faction, locals, Some(memberships))
    }

    fn authored_reaction(esm: Option<&EsmIndex>, from: u32, to: u32) -> Option<u8> {
        esm?.faction_records.get(&from)?.reactions.iter().find(|r| r.faction_id == to)
            .map(|r| r.group_combat_reaction.min(3) as u8)
    }

    /// Directional combat reaction of `from` faction members toward `to` faction members.
    pub fn reaction(&self, esm: Option<&EsmIndex>, from: u32, to: u32) -> u8 {
        self.reaction_overrides.get(&(from, to)).copied()
            .or_else(|| Self::authored_reaction(esm, from, to))
            .unwrap_or(if from == to && from != 0 { REACTION_ALLY } else { REACTION_NEUTRAL })
    }

    /// `GetFactionReaction`: `XNAM` disposition modifier of `from` toward `to` (runtime overrides first).
    pub fn modifier(&self, esm: Option<&EsmIndex>, from: u32, to: u32) -> i32 {
        if let Some(&v) = self.modifier_overrides.get(&(from, to)) {
            return v;
        }
        esm.and_then(|e| e.faction_records.get(&from))
            .and_then(|f| f.reactions.iter().find(|r| r.faction_id == to))
            .map(|r| r.modifier)
            .unwrap_or(0)
    }

    /// Combined reaction of an actor in `a` toward an actor in `b` (see module docs).
    pub fn reaction_between(&self, esm: Option<&EsmIndex>, a: &[(u32, i8)], b: &[(u32, i8)]) -> u8 {
        let rank = |r: u8| match r {
            REACTION_ALLY => 3,
            REACTION_FRIEND => 2,
            REACTION_ENEMY => 1,
            _ => 0,
        };
        let mut best = REACTION_NEUTRAL;
        let mut implicit_ally = false;
        let mut scripted = false;
        for &(fa, ra) in a {
            if fa == 0 || ra < 0 { continue; }
            for &(fb, rb) in b {
                if fb == 0 || rb < 0 { continue; }
                let r = if let Some(&value) = self.reaction_overrides.get(&(fa, fb)) {
                    scripted = true;
                    value
                } else if let Some(value) = Self::authored_reaction(esm, fa, fb) {
                    value
                } else {
                    // A shared dialogue or idle group can survive a scripted
                    // split. Its missing self row must not hide SetEnemy.
                    implicit_ally |= fa == fb;
                    continue;
                };
                if r == REACTION_ALLY { return r; }
                if rank(r) > rank(best) { best = r; }
            }
        }
        if implicit_ally && !scripted && best == REACTION_NEUTRAL { REACTION_ALLY } else { best }
    }

    /// Apply `SetEnemy f1 f2 [f1to2 f2to1]` (`0 = Enemy`, `1 = Neutral`).
    pub fn set_enemy(&mut self, f1: u32, f2: u32, f1_to_f2_neutral: bool, f2_to_f1_neutral: bool) {
        if f1 == 0 || f2 == 0 {
            return;
        }
        let pick = |neutral: bool| if neutral { REACTION_NEUTRAL } else { REACTION_ENEMY };
        self.reaction_overrides.insert((f1, f2), pick(f1_to_f2_neutral));
        self.reaction_overrides.insert((f2, f1), pick(f2_to_f1_neutral));
    }

    /// Apply `SetAlly f1 f2 [f1to2 f2to1]` (`0 = Ally`, `1 = Friend`).
    pub fn set_ally(&mut self, f1: u32, f2: u32, f1_to_f2_friend: bool, f2_to_f1_friend: bool) {
        if f1 == 0 || f2 == 0 {
            return;
        }
        let pick = |friend: bool| if friend { REACTION_FRIEND } else { REACTION_ALLY };
        self.reaction_overrides.insert((f1, f2), pick(f1_to_f2_friend));
        self.reaction_overrides.insert((f2, f1), pick(f2_to_f1_friend));
    }
}

/// Decide whether an actor with `aggression` initiates combat against a target given the combined
/// `reaction` toward it and whether the target's factions are flagged by `SetPCEnemyOfFaction`.
pub fn aggression_attacks(aggression: u8, reaction: u8) -> bool {
    match reaction {
        REACTION_ALLY | REACTION_FRIEND => aggression >= AGGRESSION_FRENZIED,
        REACTION_ENEMY => aggression >= AGGRESSION_AGGRESSIVE,
        _ => aggression >= AGGRESSION_VERY_AGGRESSIVE,
    }
}

/// Reaction of an actor (`actor_factions`) toward the player, honoring `pc_enemy_factions`.
pub fn reaction_toward_player(
    rt: &FactionRuntime,
    esm: Option<&EsmIndex>,
    actor_factions: &[(u32, i8)],
    player_factions: &[(u32, i8)],
    pc_enemy_factions: &HashSet<u32>,
) -> u8 {
    if actor_factions.iter().any(|(f, _)| pc_enemy_factions.contains(f)) {
        return REACTION_ENEMY;
    }
    rt.reaction_between(esm, actor_factions, player_factions)
}

impl EsmIndex {
    /// Base `SNAM` factions of an `NPC_`/`CREA` (following `TPLT` when `Use Factions` is set or the
    /// record has none).
    pub fn actor_base_factions(&self, base_id: u32) -> Vec<(u32, i8)> {
        let mut cur = base_id;
        for _ in 0..6 {
            if let Some(n) = self.npcs.get(&cur) {
                let use_tpl = (n.stats.template_flags & crate::esm::TPLT_USE_FACTIONS) != 0
                    || n.factions.is_empty();
                match n.template_id.filter(|_| use_tpl) {
                    Some(t) => cur = self.resolve_leveled_npc(t, 1, 0, 4).unwrap_or(t),
                    None => return n.factions.clone(),
                }
            } else if let Some(c) = self.creatures.get(&cur) {
                let use_tpl = (c.stats.template_flags & crate::esm::TPLT_USE_FACTIONS) != 0
                    || c.factions.is_empty();
                match c.template_id.filter(|_| use_tpl) {
                    Some(t) => cur = self.resolve_leveled_creature(t, 4).unwrap_or(t),
                    None => return c.factions.clone(),
                }
            } else {
                return Vec::new();
            }
        }
        Vec::new()
    }

    /// Combat profile `(aggression, stats)` of an `NPC_`/`CREA`, following `TPLT` for
    /// `Use AI Data` (aggression/confidence/assistance) and `Use Stats` (SPECIAL/skills/level).
    pub fn actor_base_profile(&self, base_id: u32) -> Option<ActorBaseProfile> {
        let (mut aggression, mut stats, acbs_flags, level, is_creature, health, attack_damage, tpl) =
            if let Some(n) = self.npcs.get(&base_id) {
                (n.aggression, n.stats, n.acbs_flags, n.level, false, n.base_health, 0i16, n.template_id)
            } else if let Some(c) = self.creatures.get(&base_id) {
                (
                    c.aggression,
                    c.stats,
                    c.acbs_flags,
                    c.level,
                    true,
                    c.health as i32,
                    c.attack_damage,
                    c.template_id,
                )
            } else {
                return None;
            };
        let (mut acbs_flags, mut level, mut health, mut attack_damage) = (acbs_flags, level, health, attack_damage);
        let tflags = stats.template_flags;
        let mut cur_tpl = tpl;
        for _ in 0..6 {
            let Some(t) = cur_tpl else { break };
            let tid = if is_creature {
                self.resolve_leveled_creature(t, 4).unwrap_or(t)
            } else {
                self.resolve_leveled_npc(t, 1, 0, 4).unwrap_or(t)
            };
            let (t_aggr, t_stats, t_flags, t_level, t_health, t_dmg, t_next) = if let Some(n) = self.npcs.get(&tid) {
                (n.aggression, n.stats, n.acbs_flags, n.level, n.base_health, 0i16, n.template_id)
            } else if let Some(c) = self.creatures.get(&tid) {
                (c.aggression, c.stats, c.acbs_flags, c.level, c.health as i32, c.attack_damage, c.template_id)
            } else {
                break;
            };
            if (tflags & crate::esm::TPLT_USE_AI_DATA) != 0 {
                aggression = t_aggr;
                stats.confidence = t_stats.confidence;
                stats.assistance = t_stats.assistance;
                stats.energy = t_stats.energy;
                stats.responsibility = t_stats.responsibility;
                stats.mood = t_stats.mood;
                stats.aggro_radius_behavior = t_stats.aggro_radius_behavior;
                stats.aggro_radius = t_stats.aggro_radius;
            }
            if (tflags & crate::esm::TPLT_USE_STATS) != 0 {
                stats.special = t_stats.special;
                stats.skills = t_stats.skills;
                stats.calc_min_level = t_stats.calc_min_level;
                stats.calc_max_level = t_stats.calc_max_level;
                stats.combat_skill = t_stats.combat_skill;
                stats.magic_skill = t_stats.magic_skill;
                stats.stealth_skill = t_stats.stealth_skill;
                stats.parsed |= t_stats.parsed;
                level = t_level;
                acbs_flags = (acbs_flags & !crate::esm::ACBS_FLAG_PC_LEVEL_MULT)
                    | (t_flags & crate::esm::ACBS_FLAG_PC_LEVEL_MULT);
                health = t_health;
                if is_creature {
                    attack_damage = t_dmg;
                }
            }
            if (tflags & crate::esm::TPLT_USE_TRAITS) != 0 {
                stats.karma = t_stats.karma;
            }
            if (tflags & crate::esm::TPLT_USE_BASE_DATA) != 0 {
                acbs_flags = (acbs_flags & !crate::esm::ACBS_FLAG_ESSENTIAL)
                    | (t_flags & crate::esm::ACBS_FLAG_ESSENTIAL);
            }
            cur_tpl = t_next;
        }
        Some(ActorBaseProfile {
            base_id,
            is_creature,
            aggression,
            stats,
            acbs_flags,
            level,
            base_health: health,
            attack_damage,
        })
    }
}

/// Template-resolved base combat profile of an actor base record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorBaseProfile {
    pub base_id: u32,
    pub is_creature: bool,
    pub aggression: u8,
    pub stats: crate::esm::ActorBaseStats,
    pub acbs_flags: u32,
    pub level: i16,
    /// `NPC_::DATA` base health or `CREA::DATA` health.
    pub base_health: i32,
    /// `CREA::DATA` attack damage (`0` for NPCs).
    pub attack_damage: i16,
}

impl ActorBaseProfile {
    pub fn is_essential(&self) -> bool {
        (self.acbs_flags & crate::esm::ACBS_FLAG_ESSENTIAL) != 0
    }

    pub fn effective_level(&self, pc_level: u32) -> u32 {
        crate::esm::effective_actor_level(self.acbs_flags, self.level, &self.stats, pc_level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faction_runtime_memberships_and_reactions() {
        let mut rt = FactionRuntime::default();
        let base = [(10u32, 0i8), (11, 1)];
        assert_eq!(rt.effective_factions(5, &base), vec![(10, 0), (11, 1)]);
        rt.set_membership(5, 12, Some(0));
        rt.set_membership(5, 10, None);
        let eff = rt.effective_factions(5, &base);
        assert!(eff.contains(&(12, 0)) && eff.contains(&(11, 1)) && !eff.iter().any(|(f, _)| *f == 10));
        rt.clear_all(5);
        assert!(rt.effective_factions(5, &base).is_empty());

        // Directional SetEnemy overrides.
        rt.set_enemy(100, 200, false, true);
        assert_eq!(rt.reaction(None, 100, 200), REACTION_ENEMY);
        assert_eq!(rt.reaction(None, 200, 100), REACTION_NEUTRAL);
        rt.set_ally(100, 300, false, true);
        assert_eq!(rt.reaction(None, 100, 300), REACTION_ALLY);
        assert_eq!(rt.reaction(None, 300, 100), REACTION_FRIEND);
        // Friendliest declared pair wins. Legacy shared membership remains available.
        assert_eq!(rt.reaction_between(None, &[(100, 0)], &[(200, 0), (300, 0)]), REACTION_ALLY);
        assert_eq!(rt.reaction_between(None, &[(100, 0)], &[(200, 0)]), REACTION_ENEMY);
        assert_eq!(rt.reaction_between(None, &[(7, 0)], &[(7, 2)]), REACTION_ALLY);
    }

    #[test]
    fn shared_membership_does_not_hide_a_directional_runtime_split() {
        let mut rt = FactionRuntime::default();
        let a = [(10, 0), (30, 0)];
        let b = [(30, 0), (20, 2)];
        let relation = |rt: &FactionRuntime, a: &[(u32, i8)], b: &[(u32, i8)]| rt.reaction_between(None, a, b);
        assert_eq!(relation(&rt, &a, &b), REACTION_ALLY);
        rt.set_enemy(10, 99, false, false);
        assert_eq!(relation(&rt, &a, &b), REACTION_ALLY); // unrelated edit
        rt.set_enemy(10, 20, false, true);
        assert_eq!(relation(&rt, &a, &b), REACTION_ENEMY);
        assert_eq!(relation(&rt, &[a[1], a[0]], &[b[1], b[0]]), REACTION_ENEMY);
        assert_eq!(relation(&rt, &b, &a), REACTION_NEUTRAL);
        assert_eq!(relation(&rt, &[(10, -1), (30, 0)], &b), REACTION_ALLY);
        assert_eq!(relation(&rt, &[(0, 0)], &[(0, 0)]), REACTION_NEUTRAL);
        assert_eq!(relation(&rt, &[(30, -1)], &b), REACTION_NEUTRAL);
        rt.set_ally(10, 20, true, false);
        assert_eq!(relation(&rt, &a, &b), REACTION_FRIEND);
        assert_eq!(relation(&rt, &b, &a), REACTION_ALLY);
        rt.set_enemy(30, 30, false, false);
        assert_eq!(rt.reaction(None, 30, 30), REACTION_ENEMY);
        assert_eq!(relation(&rt, &[(30, 0)], &[(30, 0)]), REACTION_ENEMY);
        assert_eq!(relation(&rt, &a, &b), REACTION_FRIEND);
        rt.set_ally(30, 30, false, false);
        assert_eq!(relation(&rt, &a, &b), REACTION_ALLY);
    }

    #[test]
    fn shared_idle_faction_does_not_hide_authored_enemy_reaction() {
        use crate::esm::{EsmIndex, FactionReaction, FactionRecord};
        let mut esm = EsmIndex::from_parts(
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
        const NCR: u32 = 0x000A_46E7;
        const KHANS: u32 = 0x000E_78C5;
        const GENERAL_IDLE: u32 = 0x0007_11A6;
        esm.faction_records.insert(
            NCR,
            FactionRecord {
                form_id: NCR,
                edid: "NCRFactionNV".into(),
                full_name: "NCR".into(),
                flags: 0,
                reactions: vec![
                    FactionReaction { faction_id: NCR, modifier: 0, group_combat_reaction: u32::from(REACTION_ALLY) },
                    FactionReaction { faction_id: KHANS, modifier: 0, group_combat_reaction: u32::from(REACTION_ENEMY) },
                ],
            },
        );
        esm.faction_records.insert(
            GENERAL_IDLE,
            FactionRecord {
                form_id: GENERAL_IDLE,
                edid: "GeneralIdleFaction".into(),
                full_name: String::new(),
                flags: 0,
                reactions: vec![],
            },
        );
        let rt = FactionRuntime::default();
        let ranger = [(NCR, 0), (GENERAL_IDLE, 0)];
        let khan = [(KHANS, 0), (GENERAL_IDLE, 0)];
        assert_eq!(
            rt.reaction_between(Some(&esm), &ranger, &khan),
            REACTION_ENEMY,
            "shared dialogue/idle faction must not override authored XNAM Enemy reaction"
        );
        let trooper = [(NCR, 0), (GENERAL_IDLE, 0)];
        assert_eq!(rt.reaction_between(Some(&esm), &ranger, &trooper), REACTION_ALLY);
    }

    #[test]
    fn aggression_matrix_matches_geck() {
        assert!(!aggression_attacks(0, REACTION_ENEMY));
        assert!(aggression_attacks(1, REACTION_ENEMY));
        assert!(!aggression_attacks(1, REACTION_NEUTRAL));
        assert!(aggression_attacks(2, REACTION_NEUTRAL));
        assert!(!aggression_attacks(2, REACTION_FRIEND));
        assert!(aggression_attacks(3, REACTION_ALLY));
    }
}
