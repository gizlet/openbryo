//! Generic Zero-Glue Bethesda Companion Framework & Fallout: New Vegas 8-Slot Companion Wheel.
//!
//! Works universally for ANY recruited NPC or creature teammate (`SetPlayerTeammate` SCDA opcode
//! or `PACK_TYPE_FOLLOW` companion — ED-E, Craig Boone, Sunny Smiles, Cheyenne, Rex, Cass, or
//! any modded/Fallout 3 companion!) with:
//! - Classic FNV active party limit (`1` humanoid + `1` non-humanoid companion simultaneously)
//! - All 8 Companion Wheel actions: Follow/Wait, Ranged/Melee, Aggressive/Passive, Close/Far,
//!   `OpenTeammateContainer` shared inventory with auto-equip best weapon/armor, Use Stimpak,
//!   Talk (`DialogueSession`), and Dismiss back to home cell via `WorldActorRegistry`
//! - Essential unconscious recovery in normal mode (`12s` or combat end -> recover to 50% HP)
//! - Seamless travel across `XTEL` portals, streaming exterior tiles, and World Map Fast Travel!

use std::collections::HashSet;

use openbryo_formats::esm::EsmIndex;

use crate::portal::{describe_owner_at_pos, ActorWorldPlacement, WorldActorRegistry};
use crate::rpg::InventoryItem;

/// Classic Fallout: New Vegas party slots: 1 humanoid + 1 non-humanoid (e.g. Boone + ED-E).
pub const MAX_HUMANOID_COMPANIONS: usize = 1;
pub const MAX_NON_HUMANOID_COMPANIONS: usize = 1;
/// Seconds a knocked-out companion stays unconscious in normal mode before standing back up.
pub const COMPANION_UNCONSCIOUS_DURATION: f32 = 12.0;

/// All 8 radial actions on the Fallout: New Vegas Companion Wheel (ordered clockwise from North).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompanionWheelAction {
    /// North (0): Follow Me ↔ Wait Here
    ToggleFollowWait = 0,
    /// North-East (1): Use Ranged ↔ Use Melee
    ToggleWeaponPref = 1,
    /// East (2): Be Aggressive ↔ Be Passive
    ToggleAggression = 2,
    /// South-East (3): Keep Distance ↔ Follow Close
    ToggleFollowDist = 3,
    /// South (4): Open Inventory (`OpenTeammateContainer`)
    OpenInventory = 4,
    /// South-West (5): Use Stimpak to heal companion HP & limbs
    UseStimpak = 5,
    /// West (6): Talk (open real ESM `DialogueSession`)
    Talk = 6,
    /// North-West (7): Dismiss companion back to home cell
    Dismiss = 7,
}

impl CompanionWheelAction {
    pub const ALL: [Self; 8] = [
        Self::ToggleFollowWait,
        Self::ToggleWeaponPref,
        Self::ToggleAggression,
        Self::ToggleFollowDist,
        Self::OpenInventory,
        Self::UseStimpak,
        Self::Talk,
        Self::Dismiss,
    ];

    pub fn from_index(idx: usize) -> Self {
        Self::ALL[idx % 8]
    }

    pub fn label(self, comp: &CompanionState, is_zh: bool) -> &'static str {
        match self {
            Self::ToggleFollowWait => {
                if comp.stance_wait {
                    if is_zh { "跟随我" } else { "Follow Me" }
                } else if is_zh {
                    "原地等待"
                } else {
                    "Wait Here"
                }
            }
            Self::ToggleWeaponPref => {
                if comp.prefer_melee {
                    if is_zh { "使用远程" } else { "Use Ranged" }
                } else if is_zh {
                    "使用近战"
                } else {
                    "Use Melee"
                }
            }
            Self::ToggleAggression => {
                if comp.aggressive {
                    if is_zh { "被动防守" } else { "Be Passive" }
                } else if is_zh {
                    "积极进攻"
                } else {
                    "Be Aggressive"
                }
            }
            Self::ToggleFollowDist => {
                if comp.follow_close {
                    if is_zh { "保持距离" } else { "Keep Distance" }
                } else if is_zh {
                    "贴身跟随"
                } else {
                    "Follow Close"
                }
            }
            Self::OpenInventory => {
                if is_zh { "交换装备" } else { "Open Inventory" }
            }
            Self::UseStimpak => {
                if is_zh { "使用治疗针" } else { "Use Stimpak" }
            }
            Self::Talk => {
                if is_zh { "对话" } else { "Talk" }
            }
            Self::Dismiss => {
                if is_zh { "解散同伴" } else { "Dismiss" }
            }
        }
    }
}

/// Persistent state of one active recruited companion (saved in `SaveData` v7).
#[derive(Clone, Debug, PartialEq)]
pub struct CompanionState {
    pub ref_id: u32,
    pub base_id: u32,
    pub edid: String,
    pub name: String,
    pub is_non_humanoid: bool,
    pub home_cell_id: u32,
    pub home_cell_name: String,
    pub home_world_edid: String,
    pub home_pos: [f32; 3],
    pub stance_wait: bool,
    pub prefer_melee: bool,
    pub aggressive: bool,
    pub follow_close: bool,
    pub inventory: Vec<InventoryItem>,
    pub equipped_weapon: Option<u32>,
    pub equipped_armor: Option<u32>,
    pub hp: f32,
    pub max_hp: f32,
    pub limb_conditions: [f32; 6],
    pub unconscious_timer: f32,
}

impl CompanionState {
    #[inline]
    pub fn is_unconscious(&self) -> bool {
        self.unconscious_timer > 0.0
    }

    #[inline]
    pub fn follow_distance_units(&self) -> f32 {
        if self.follow_close {
            115.0
        } else {
            260.0
        }
    }

    /// Automatically equip the highest-damage weapon matching `prefer_melee` (falling back to best
    /// overall weapon) and the highest-DT armor currently in this companion's inventory.
    pub fn equip_best_gear(&mut self, esm: &EsmIndex) {
        let mut best_pref_weap: Option<(u32, f32)> = None;
        let mut best_any_weap: Option<(u32, f32)> = None;
        let mut best_armor: Option<(u32, f32)> = None;

        for it in &self.inventory {
            if it.count == 0 {
                continue;
            }
            if let Some(w) = esm.weapons.get(&it.form_id) {
                let is_melee = w.ammo_id.is_none() || w.anim_type <= 2;
                let score = (w.base_damage as f32) * (0.5 + 0.5 * (it.condition / 100.0));
                if best_any_weap.map(|(_, s)| score > s).unwrap_or(true) {
                    best_any_weap = Some((it.form_id, score));
                }
                if is_melee == self.prefer_melee
                    && best_pref_weap.map(|(_, s)| score > s).unwrap_or(true)
                {
                    best_pref_weap = Some((it.form_id, score));
                }
            } else if let Some(a) = esm.armors.get(&it.form_id) {
                let dt = a.dt.max((a.ar as f32) * 0.25);
                if best_armor.map(|(_, s)| dt > s).unwrap_or(true) {
                    best_armor = Some((it.form_id, dt));
                }
            }
        }

        self.equipped_weapon = best_pref_weap.or(best_any_weap).map(|(id, _)| id);
        self.equipped_armor = best_armor.map(|(id, _)| id);
    }

    pub fn add_item(&mut self, form_id: u32, count: u32, condition: f32) {
        if count == 0 {
            return;
        }
        if let Some(it) = self.inventory.iter_mut().find(|i| i.form_id == form_id) {
            it.count = it.count.saturating_add(count);
        } else {
            self.inventory.push(InventoryItem {
                form_id,
                count,
                condition: condition.clamp(0.0, 100.0),
            });
        }
    }

    pub fn remove_item(&mut self, form_id: u32, count: u32) -> bool {
        let Some(pos) = self.inventory.iter().position(|i| i.form_id == form_id) else {
            return false;
        };
        if self.inventory[pos].count < count {
            return false;
        }
        self.inventory[pos].count -= count;
        if self.inventory[pos].count == 0 {
            self.inventory.remove(pos);
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
            }
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecruitOutcome {
    Recruited,
    AlreadyActive,
    HumanoidSlotFull,
    NonHumanoidSlotFull,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CompanionWheelOutcome {
    Toggled { message_en: String, message_zh: String },
    Healed { hp_restored: f32, new_hp: f32, max_hp: f32 },
    NoStimpak,
    AlreadyFullHealth,
    OpenTransfer(u32),
    OpenDialogue(u32),
    Dismissed { name: String, home_cell_name: String },
    NotFound,
}

/// Generic manager for active Fallout companions (default: 1 humanoid + 1 non-humanoid).
#[derive(Clone, Debug, PartialEq)]
pub struct CompanionManager {
    pub active: Vec<CompanionState>,
    pub max_humanoid: usize,
    pub max_non_humanoid: usize,
}

impl Default for CompanionManager {
    fn default() -> Self {
        Self {
            active: Vec::new(),
            max_humanoid: MAX_HUMANOID_COMPANIONS,
            max_non_humanoid: MAX_NON_HUMANOID_COMPANIONS,
        }
    }
}

impl CompanionManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_companion(&self, ref_id: u32) -> bool {
        self.active.iter().any(|c| c.ref_id == ref_id)
    }

    pub fn get(&self, ref_id: u32) -> Option<&CompanionState> {
        self.active.iter().find(|c| c.ref_id == ref_id)
    }

    pub fn get_mut(&mut self, ref_id: u32) -> Option<&mut CompanionState> {
        self.active.iter_mut().find(|c| c.ref_id == ref_id)
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    pub fn humanoid_count(&self) -> usize {
        self.active.iter().filter(|c| !c.is_non_humanoid).count()
    }

    pub fn non_humanoid_count(&self) -> usize {
        self.active.iter().filter(|c| c.is_non_humanoid).count()
    }

    /// Recruit an actor generically using real `EsmIndex` metadata (NPC/CREA inventory, HP, home cell).
    #[allow(clippy::too_many_arguments)]
    pub fn recruit(
        &mut self,
        esm: &EsmIndex,
        ref_id: u32,
        base_id: u32,
        is_non_humanoid: bool,
        edid: &str,
        name: &str,
        home_cell_id: u32,
        home_cell_name: &str,
        home_world_edid: &str,
        home_pos: [f32; 3],
        max_hp: f32,
    ) -> RecruitOutcome {
        if let Some(existing) = self.get_mut(ref_id) {
            existing.stance_wait = false;
            return RecruitOutcome::AlreadyActive;
        }
        if is_non_humanoid && self.non_humanoid_count() >= self.max_non_humanoid {
            return RecruitOutcome::NonHumanoidSlotFull;
        }
        if !is_non_humanoid && self.humanoid_count() >= self.max_humanoid {
            return RecruitOutcome::HumanoidSlotFull;
        }

        // Seed starting inventory directly from ESM `NPC_` / `CREA` `CNTO` items
        let mut inventory = Vec::new();
        if is_non_humanoid {
            if let Some(crea) = esm.creatures.get(&base_id) {
                for &(fid, qty) in &crea.inventory {
                    if qty > 0 {
                        inventory.push(InventoryItem::new(fid, qty as u32));
                    }
                }
            }
        } else if let Some(npc) = esm.npcs.get(&base_id) {
            for &(fid, qty) in &npc.item_counts {
                if qty > 0 {
                    inventory.push(InventoryItem::new(fid, qty as u32));
                }
            }
        }

        let eff_max_hp = max_hp.max(100.0);
        let mut comp = CompanionState {
            ref_id,
            base_id,
            edid: edid.to_string(),
            name: if name.trim().is_empty() {
                edid.to_string()
            } else {
                name.to_string()
            },
            is_non_humanoid,
            home_cell_id,
            home_cell_name: home_cell_name.to_string(),
            home_world_edid: if home_world_edid.is_empty() {
                if home_cell_id != 0
                    && esm.interior_cells.iter().any(|c| c.form_id == home_cell_id)
                {
                    String::new()
                } else {
                    esm.default_world_edid().to_string()
                }
            } else {
                home_world_edid.to_string()
            },
            home_pos,
            stance_wait: false,
            prefer_melee: false,
            aggressive: true,
            follow_close: false,
            inventory,
            equipped_weapon: None,
            equipped_armor: None,
            hp: eff_max_hp,
            max_hp: eff_max_hp,
            limb_conditions: [100.0; 6],
            unconscious_timer: 0.0,
        };
        comp.equip_best_gear(esm);
        self.active.push(comp);
        RecruitOutcome::Recruited
    }

    /// Recruit an actor by ref FormID directly from `EsmIndex::persistent_actors` (triggered
    /// automatically when `SCDA` `SetPlayerTeammate 1` runs!).
    pub fn recruit_from_esm_ref(&mut self, esm: &EsmIndex, ref_id: u32) -> RecruitOutcome {
        if self.is_companion(ref_id) {
            return RecruitOutcome::AlreadyActive;
        }
        let Some(meta) = esm.persistent_actors.get(&ref_id) else {
            return self.recruit(
                esm,
                ref_id,
                0,
                false,
                &format!("Companion_{ref_id:08x}"),
                &format!("Companion 0x{ref_id:08x}"),
                0,
                "",
                esm.default_world_edid(),
                [0.0; 3],
                140.0,
            );
        };
        let (name, max_hp) = if meta.is_creature {
            esm.creatures
                .get(&meta.base_id)
                .map(|c| {
                    let n = if !c.full_name.is_empty() {
                        c.full_name.clone()
                    } else {
                        c.edid.clone()
                    };
                    (n, (c.health as f32).max(120.0))
                })
                .unwrap_or_else(|| (meta.edid.clone(), 120.0))
        } else {
            esm.npcs
                .get(&meta.base_id)
                .map(|n| {
                    let nm = if !n.full_name.is_empty() {
                        n.full_name.clone()
                    } else {
                        n.edid.clone()
                    };
                    (nm, (n.base_health as f32).max(140.0))
                })
                .unwrap_or_else(|| (meta.edid.clone(), 140.0))
        };
        let (home_cell_id, home_cell_name, home_world_edid) =
            describe_owner_at_pos(esm, meta.home_owner, meta.home_pos);

        self.recruit(
            esm,
            ref_id,
            meta.base_id,
            meta.is_creature,
            &meta.edid,
            &name,
            home_cell_id,
            &home_cell_name,
            &home_world_edid,
            meta.home_pos,
            max_hp,
        )
    }

    /// Execute any of the 8 Fallout Companion Wheel actions on `ref_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_wheel_action(
        &mut self,
        ref_id: u32,
        action: CompanionWheelAction,
        esm: &EsmIndex,
        player_inventory: &mut Vec<InventoryItem>,
        world_actors: &mut WorldActorRegistry,
        player_teammates: &mut HashSet<u32>,
    ) -> CompanionWheelOutcome {
        let Some(idx) = self.active.iter().position(|c| c.ref_id == ref_id) else {
            return CompanionWheelOutcome::NotFound;
        };

        match action {
            CompanionWheelAction::ToggleFollowWait => {
                let c = &mut self.active[idx];
                c.stance_wait = !c.stance_wait;
                if c.stance_wait {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} is now waiting here.", c.name),
                        message_zh: format!("{} 正在原地等待。", c.name),
                    }
                } else {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} is following you.", c.name),
                        message_zh: format!("{} 正在跟随你。", c.name),
                    }
                }
            }
            CompanionWheelAction::ToggleWeaponPref => {
                let c = &mut self.active[idx];
                c.prefer_melee = !c.prefer_melee;
                c.equip_best_gear(esm);
                if c.prefer_melee {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} switched to Melee weapons.", c.name),
                        message_zh: format!("{} 已切换为近战武器。", c.name),
                    }
                } else {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} switched to Ranged weapons.", c.name),
                        message_zh: format!("{} 已切换为远程武器。", c.name),
                    }
                }
            }
            CompanionWheelAction::ToggleAggression => {
                let c = &mut self.active[idx];
                c.aggressive = !c.aggressive;
                if c.aggressive {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} set to Aggressive.", c.name),
                        message_zh: format!("{} 已切换为积极进攻。", c.name),
                    }
                } else {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} set to Passive.", c.name),
                        message_zh: format!("{} 已切换为被动防守。", c.name),
                    }
                }
            }
            CompanionWheelAction::ToggleFollowDist => {
                let c = &mut self.active[idx];
                c.follow_close = !c.follow_close;
                if c.follow_close {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} will follow closely.", c.name),
                        message_zh: format!("{} 将贴身跟随。", c.name),
                    }
                } else {
                    CompanionWheelOutcome::Toggled {
                        message_en: format!("{} will keep distance.", c.name),
                        message_zh: format!("{} 将保持距离。", c.name),
                    }
                }
            }
            CompanionWheelAction::OpenInventory => CompanionWheelOutcome::OpenTransfer(ref_id),
            CompanionWheelAction::UseStimpak => {
                let c = &mut self.active[idx];
                let needs_heal = c.hp < c.max_hp - 0.5
                    || c.unconscious_timer > 0.0
                    || c.limb_conditions.iter().any(|&v| v < 99.5);
                if !needs_heal {
                    return CompanionWheelOutcome::AlreadyFullHealth;
                }
                let stim_pos = player_inventory.iter().position(|it| {
                    it.count > 0
                        && esm
                            .alchs
                            .get(&it.form_id)
                            .map(|a| {
                                let el = a.edid.to_ascii_lowercase();
                                el.contains("stimpak") || a.full_name.contains("治疗针")
                            })
                            .unwrap_or(false)
                });
                let Some(sp) = stim_pos else {
                    return CompanionWheelOutcome::NoStimpak;
                };
                player_inventory[sp].count -= 1;
                if player_inventory[sp].count == 0 {
                    player_inventory.remove(sp);
                }
                let before = c.hp;
                let heal_amt = (c.max_hp * 0.55).max(60.0);
                c.hp = (c.hp + heal_amt).min(c.max_hp);
                c.limb_conditions = [100.0; 6];
                c.unconscious_timer = 0.0;
                CompanionWheelOutcome::Healed {
                    hp_restored: (c.hp - before).max(0.0),
                    new_hp: c.hp,
                    max_hp: c.max_hp,
                }
            }
            CompanionWheelAction::Talk => CompanionWheelOutcome::OpenDialogue(ref_id),
            CompanionWheelAction::Dismiss => {
                let c = self.active.remove(idx);
                player_teammates.remove(&c.ref_id);
                world_actors.record(ActorWorldPlacement {
                    actor_ref_id: c.ref_id,
                    base_id: c.base_id,
                    is_creature: c.is_non_humanoid,
                    edid: c.edid.clone(),
                    cell_id: c.home_cell_id,
                    cell_name: c.home_cell_name.clone(),
                    world_edid: c.home_world_edid.clone(),
                    pos: c.home_pos,
                    yaw_rad: 0.0,
                    active_pack_id: None,
                    is_following_player: false,
                    is_dead: false,
                    hp: c.max_hp,
                });
                CompanionWheelOutcome::Dismissed {
                    name: c.name,
                    home_cell_name: c.home_cell_name,
                }
            }
        }
    }

    /// Give `count` of `form_id` from Courier to Companion `ref_id`, auto-equipping best gear.
    pub fn transfer_to_companion(
        &mut self,
        ref_id: u32,
        form_id: u32,
        count: u32,
        esm: &EsmIndex,
        player_inventory: &mut Vec<InventoryItem>,
        player_equipped_weapon: &mut Option<u32>,
        player_equipped_armor: &mut Option<u32>,
    ) -> bool {
        if count == 0 {
            return false;
        }
        let Some(p_idx) = player_inventory.iter().position(|i| i.form_id == form_id) else {
            return false;
        };
        if player_inventory[p_idx].count < count {
            return false;
        }
        let cond = player_inventory[p_idx].condition;
        let Some(comp) = self.get_mut(ref_id) else {
            return false;
        };
        player_inventory[p_idx].count -= count;
        if player_inventory[p_idx].count == 0 {
            player_inventory.remove(p_idx);
            if *player_equipped_weapon == Some(form_id) {
                *player_equipped_weapon = None;
            }
            if *player_equipped_armor == Some(form_id) {
                *player_equipped_armor = None;
            }
        }
        comp.add_item(form_id, count, cond);
        comp.equip_best_gear(esm);
        true
    }

    /// Take `count` of `form_id` from Companion `ref_id` back into the Courier's inventory.
    pub fn transfer_from_companion(
        &mut self,
        ref_id: u32,
        form_id: u32,
        count: u32,
        esm: &EsmIndex,
        player_inventory: &mut Vec<InventoryItem>,
    ) -> bool {
        if count == 0 {
            return false;
        }
        let Some(comp) = self.get_mut(ref_id) else {
            return false;
        };
        let cond = comp
            .inventory
            .iter()
            .find(|i| i.form_id == form_id)
            .map(|i| i.condition)
            .unwrap_or(100.0);
        if !comp.remove_item(form_id, count) {
            return false;
        }
        comp.equip_best_gear(esm);
        if let Some(it) = player_inventory.iter_mut().find(|i| i.form_id == form_id) {
            it.count = it.count.saturating_add(count);
        } else {
            player_inventory.push(InventoryItem {
                form_id,
                count,
                condition: cond,
            });
        }
        true
    }

    /// Apply essential-unconsciousness rule in normal mode (`!is_hardcore`): if companion drops
    /// to `<= 0` HP, knock them unconscious for `12s` instead of dying permanently!
    /// Returns `true` if the companion fell unconscious (essential protection triggered).
    pub fn apply_damage(&mut self, ref_id: u32, dmg: f32, is_hardcore: bool) -> bool {
        let Some(comp) = self.get_mut(ref_id) else {
            return false;
        };
        comp.hp = (comp.hp - dmg.max(0.0)).max(0.0);
        if comp.hp <= 0.0 && !is_hardcore {
            comp.hp = 1.0;
            comp.unconscious_timer = COMPANION_UNCONSCIOUS_DURATION;
            return true;
        }
        false
    }

    /// Remove a companion from the active party (e.g., permanent Hardcore death or dismissal).
    pub fn dismiss(&mut self, ref_id: u32) -> bool {
        let before = self.active.len();
        self.active.retain(|c| c.ref_id != ref_id);
        self.active.len() < before
    }

    /// Advance unconscious recovery timers; returns RefIDs of companions that just recovered!
    pub fn step_unconscious(&mut self, dt: f32, in_combat: bool) -> Vec<u32> {
        let mut recovered = Vec::new();
        for c in &mut self.active {
            if c.unconscious_timer > 0.0 {
                // Recover faster once combat ends (authentic FNV behavior!)
                let step = if in_combat { dt } else { dt * 4.0 };
                c.unconscious_timer = (c.unconscious_timer - step).max(0.0);
                if c.unconscious_timer <= 0.0 {
                    c.hp = (c.max_hp * 0.5).max(25.0);
                    recovered.push(c.ref_id);
                }
            }
        }
        recovered
    }

    /// Record fresh destination `WorldActorRegistry` placements for ALL active non-waiting
    /// companions so they arrive right beside the Courier on Fast Travel, `XTEL` door transitions,
    /// or exterior tile streaming!
    pub fn stage_travel_placements(
        &self,
        dest_cell_id: u32,
        dest_cell_name: &str,
        dest_world_edid: &str,
        dest_player_pos: [f32; 3],
        dest_yaw_rad: f32,
        world_actors: &mut WorldActorRegistry,
    ) -> Vec<u32> {
        let fwd_x = dest_yaw_rad.sin();
        let fwd_y = dest_yaw_rad.cos();
        let right_x = fwd_y;
        let right_y = -fwd_x;
        let mut moved = Vec::new();
        for (slot, c) in self.active.iter().enumerate() {
            if c.stance_wait {
                continue;
            }
            let side = if slot % 2 == 0 { 1.0 } else { -1.0 };
            let back = 76.0 + (slot as f32) * 30.0;
            let lat = side * (56.0 + ((slot / 2) as f32) * 28.0);
            let pos = [
                dest_player_pos[0] - fwd_x * back + right_x * lat,
                dest_player_pos[1] - fwd_y * back + right_y * lat,
                dest_player_pos[2],
            ];
            world_actors.record(ActorWorldPlacement {
                actor_ref_id: c.ref_id,
                base_id: c.base_id,
                is_creature: c.is_non_humanoid,
                edid: c.edid.clone(),
                cell_id: dest_cell_id,
                cell_name: dest_cell_name.to_string(),
                world_edid: dest_world_edid.to_string(),
                pos,
                yaw_rad: dest_yaw_rad,
                active_pack_id: None,
                is_following_player: true,
                is_dead: false,
                hp: c.hp.max(1.0),
            });
            moved.push(c.ref_id);
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{AlchRecord, ArmorRecord, WeaponRecord};
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn sample_esm() -> EsmIndex {
        let mut weapons = HashMap::new();
        weapons.insert(
            0x1001,
            WeaponRecord {
                form_id: 0x1001,
                edid: "HuntingRifle".into(),
                full_name: "猎枪".into(),
                model: None,
                ammo_id: Some(0x2001),
                value: 200,
                health: 100,
                weight: 6.0,
                base_damage: 52,
                clip_size: 5,
                anim_type: 5,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.1,
                spread: 0.5,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 52,
                crit_mult: 2.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        weapons.insert(
            0x1002,
            WeaponRecord {
                form_id: 0x1002,
                edid: "Machete".into(),
                full_name: "砍刀".into(),
                model: None,
                ammo_id: None,
                value: 40,
                health: 100,
                weight: 2.0,
                base_damage: 22,
                clip_size: 0,
                anim_type: 1,
                anim_mult: 1.0,
                reach: 1.2,
                min_spread: 0.0,
                spread: 0.0,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 15,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        let mut armors = HashMap::new();
        armors.insert(
            0x3001,
            ArmorRecord {
                form_id: 0x3001,
                edid: "CombatArmor".into(),
                full_name: "战斗护甲".into(),
                biped_flags: 0,
                male_model: None,
                female_model: None,
                world_model: None,
                male_alt_textures: Vec::new(),
                female_alt_textures: Vec::new(),
                value: 500,
                health: 200,
                weight: 20.0,
                ar: 15,
                dt: 15.0,
                enchantment_id: None,
                repair_list_id: None,
                script_id: None,
                biped_model_list_id: None,
            },
        );
        let mut alchs = HashMap::new();
        alchs.insert(
            0x4001,
            AlchRecord {
                form_id: 0x4001,
                edid: "Stimpak".into(),
                full_name: "治疗针".into(),
                model: None,
                weight: 0.0,
                value: 75,
                heal_hp: 45.0,
                rad_delta: 0.0,
                enit_flags: 0,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            armors,
            weapons,
            alchs,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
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
    fn companion_manager_exercises_all_8_wheel_actions_transfer_unconscious_and_dismiss() {
        let esm = sample_esm();
        let mut mgr = CompanionManager::new();
        let mut world_actors = WorldActorRegistry::new();
        let mut teammates = HashSet::new();

        // 1. Recruit 1 non-humanoid (ED-E) + 1 humanoid (Boone) simultaneously!
        assert_eq!(
            mgr.recruit(
                &esm,
                0x0017_32D1,
                0x0010_C769,
                true,
                "EDE1Ref",
                "ED-E",
                0x000D_70E2,
                "PrimmNashResidence",
                "WastelandNV",
                [2093.0, 1576.0, 7751.0],
                220.0,
            ),
            RecruitOutcome::Recruited
        );
        assert_eq!(
            mgr.recruit(
                &esm,
                0x0009_6BCE,
                0x0009_2BD2,
                false,
                "CraigBooneREF",
                "布恩",
                0x000C_AE83,
                "NovacBoonesRoom",
                "WastelandNV",
                [2936.0, 1199.0, 8963.0],
                260.0,
            ),
            RecruitOutcome::Recruited
        );
        // Second humanoid blocked cleanly by classic 1+1 limit
        assert_eq!(
            mgr.recruit(
                &esm,
                0x0013_5F19,
                0x0013_3FDD,
                false,
                "RoseofSharonCassidyREF",
                "卡斯",
                0x0014_1AA5,
                "MojaveOutpostBarracks01",
                "WastelandNV",
                [2103.0, 1961.0, 9328.0],
                240.0,
            ),
            RecruitOutcome::HumanoidSlotFull
        );
        teammates.insert(0x0017_32D1);
        teammates.insert(0x0009_6BCE);

        let mut player_inv = vec![
            InventoryItem::new(0x1001, 1), // Hunting Rifle
            InventoryItem::new(0x1002, 1), // Machete
            InventoryItem::new(0x3001, 1), // Combat Armor
            InventoryItem::new(0x4001, 2), // 2x Stimpak
        ];
        let mut p_weap = None;
        let mut p_armo = None;

        // 2. Shared inventory transfer + auto-equip best gear
        assert!(mgr.transfer_to_companion(
            0x0009_6BCE,
            0x1001,
            1,
            &esm,
            &mut player_inv,
            &mut p_weap,
            &mut p_armo
        ));
        assert!(mgr.transfer_to_companion(
            0x0009_6BCE,
            0x1002,
            1,
            &esm,
            &mut player_inv,
            &mut p_weap,
            &mut p_armo
        ));
        assert!(mgr.transfer_to_companion(
            0x0009_6BCE,
            0x3001,
            1,
            &esm,
            &mut player_inv,
            &mut p_weap,
            &mut p_armo
        ));
        assert_eq!(mgr.get(0x0009_6BCE).unwrap().equipped_weapon, Some(0x1001));
        assert_eq!(mgr.get(0x0009_6BCE).unwrap().equipped_armor, Some(0x3001));

        // 3. All 8 wheel actions
        assert!(matches!(
            mgr.apply_wheel_action(
                0x0009_6BCE,
                CompanionWheelAction::ToggleWeaponPref,
                &esm,
                &mut player_inv,
                &mut world_actors,
                &mut teammates
            ),
            CompanionWheelOutcome::Toggled { .. }
        ));
        assert!(mgr.get(0x0009_6BCE).unwrap().prefer_melee);
        assert_eq!(mgr.get(0x0009_6BCE).unwrap().equipped_weapon, Some(0x1002)); // Auto-swapped to Machete!

        let _ = mgr.apply_wheel_action(
            0x0009_6BCE,
            CompanionWheelAction::ToggleAggression,
            &esm,
            &mut player_inv,
            &mut world_actors,
            &mut teammates,
        );
        assert!(!mgr.get(0x0009_6BCE).unwrap().aggressive);

        let _ = mgr.apply_wheel_action(
            0x0009_6BCE,
            CompanionWheelAction::ToggleFollowDist,
            &esm,
            &mut player_inv,
            &mut world_actors,
            &mut teammates,
        );
        assert!(mgr.get(0x0009_6BCE).unwrap().follow_close);
        assert_eq!(mgr.get(0x0009_6BCE).unwrap().follow_distance_units(), 115.0);

        let _ = mgr.apply_wheel_action(
            0x0009_6BCE,
            CompanionWheelAction::ToggleFollowWait,
            &esm,
            &mut player_inv,
            &mut world_actors,
            &mut teammates,
        );
        assert!(mgr.get(0x0009_6BCE).unwrap().stance_wait);
        // Waiting companion is NOT moved by travel staging while active ED-E IS moved!
        let moved = mgr.stage_travel_placements(
            0x000E_1A0B,
            "PrimmCentral",
            "WastelandNV",
            [-56752.0, -52992.0, 5824.0],
            0.0,
            &mut world_actors,
        );
        assert_eq!(moved, vec![0x0017_32D1]);

        assert_eq!(
            mgr.apply_wheel_action(
                0x0017_32D1,
                CompanionWheelAction::OpenInventory,
                &esm,
                &mut player_inv,
                &mut world_actors,
                &mut teammates
            ),
            CompanionWheelOutcome::OpenTransfer(0x0017_32D1)
        );
        assert_eq!(
            mgr.apply_wheel_action(
                0x0017_32D1,
                CompanionWheelAction::Talk,
                &esm,
                &mut player_inv,
                &mut world_actors,
                &mut teammates
            ),
            CompanionWheelOutcome::OpenDialogue(0x0017_32D1)
        );

        // 4. Essential unconsciousness & Stimpak heal + auto recovery
        assert!(mgr.apply_damage(0x0017_32D1, 500.0, false));
        assert!(mgr.get(0x0017_32D1).unwrap().is_unconscious());
        let heal = mgr.apply_wheel_action(
            0x0017_32D1,
            CompanionWheelAction::UseStimpak,
            &esm,
            &mut player_inv,
            &mut world_actors,
            &mut teammates,
        );
        assert!(matches!(heal, CompanionWheelOutcome::Healed { .. }));
        assert!(!mgr.get(0x0017_32D1).unwrap().is_unconscious());

        // Test timer recovery without stimpak
        assert!(mgr.apply_damage(0x0009_6BCE, 500.0, false));
        assert!(mgr.get(0x0009_6BCE).unwrap().is_unconscious());
        let rec = mgr.step_unconscious(4.0, false); // 4s * 4x out-of-combat = 16s >= 12s
        assert_eq!(rec, vec![0x0009_6BCE]);
        assert!(!mgr.get(0x0009_6BCE).unwrap().is_unconscious());
        assert!(mgr.get(0x0009_6BCE).unwrap().hp >= 100.0);

        // 5. Transfer back + Dismiss to home cell
        assert!(mgr.transfer_from_companion(0x0009_6BCE, 0x3001, 1, &esm, &mut player_inv));
        let dis = mgr.apply_wheel_action(
            0x0009_6BCE,
            CompanionWheelAction::Dismiss,
            &esm,
            &mut player_inv,
            &mut world_actors,
            &mut teammates,
        );
        assert!(matches!(dis, CompanionWheelOutcome::Dismissed { .. }));
        assert!(!mgr.is_companion(0x0009_6BCE));
        assert!(!teammates.contains(&0x0009_6BCE));
        assert_eq!(
            world_actors.get(0x0009_6BCE).unwrap().cell_name,
            "NovacBoonesRoom"
        );
    }
}
