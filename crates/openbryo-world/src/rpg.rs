//! Core Fallout RPG state: player stats, inventory/equipment, dialogue trees, quests,
//! container/corpse looting, first-person hitscan combat, and hostile creature AI.

use std::collections::{HashMap, HashSet};

use openbryo_formats::esm::{
    eval_conditions, strip_dialogue_stage_tags, ConditionContext, DialogueInfo, EsmIndex,
};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};

use crate::actors::ActorInstance;
use crate::physics::SpatialCollider;
use crate::scene::{ContainerInstance, Scene};
use crate::script::{ScriptContext, ScriptExecReport, ScriptVm};

pub const BOBBY_PIN_FORM_ID: u32 = 0x0000_000A;

pub const SPECIAL_NAMES: [&str; 7] = [
    "Strength",
    "Perception",
    "Endurance",
    "Charisma",
    "Intelligence",
    "Agility",
    "Luck",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCategory {
    All,
    Weapons,
    Apparel,
    Aid,
    Ammo,
    Misc,
}

impl ItemCategory {
    pub const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::Weapons,
        Self::Apparel,
        Self::Aid,
        Self::Ammo,
        Self::Misc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Weapons => "WEAP",
            Self::Apparel => "ARMO",
            Self::Aid => "AID",
            Self::Ammo => "AMMO",
            Self::Misc => "MISC",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventoryItem {
    pub form_id: u32,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestProgress {
    pub quest_id: u32,
    pub edid: String,
    pub title: String,
    pub stage: i16,
    pub completed: bool,
    pub objective: String,
}

#[derive(Clone, Copy, Debug)]
pub struct FastTravelTarget {
    pub label: &'static str,
    pub cell_spec: &'static str,
    pub world_edid: &'static str,
}

pub const FAST_TRAVEL_LOCATIONS: &[FastTravelTarget] = &[
    FastTravelTarget {
        label: "Doc Mitchell's House",
        cell_spec: "GSDocMitchellHouse",
        world_edid: "WastelandNV",
    },
    FastTravelTarget {
        label: "Goodsprings",
        cell_spec: "Goodsprings",
        world_edid: "WastelandNV",
    },
    FastTravelTarget {
        label: "Prospector Saloon",
        cell_spec: "GSProspectorSaloonInterior",
        world_edid: "WastelandNV",
    },
    FastTravelTarget {
        label: "Goodsprings General Store",
        cell_spec: "GSGeneralStore",
        world_edid: "WastelandNV",
    },
    FastTravelTarget {
        label: "Goodsprings Source",
        cell_spec: "-16,-5",
        world_edid: "WastelandNV",
    },
];

/// Authentic Fallout: New Vegas Damage Threshold (DT) combat formula:
/// `dmg = max(base_dmg * 0.2, base_dmg - target_dt) * (2.0 if headshot else 1.0)`.
pub fn compute_damage(base_dmg: f32, target_dt: f32, headshot: bool) -> f32 {
    let base = base_dmg.max(1.0);
    let dt = target_dt.max(0.0);
    let mitigated = (base - dt).max(base * 0.2);
    if headshot {
        mitigated * 2.0
    } else {
        mitigated
    }
}

#[derive(Clone, Debug)]
pub struct RpgState {
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub special: [u8; 7],
    pub inventory: Vec<InventoryItem>,
    pub equipped_weapon: Option<u32>,
    pub equipped_armor: Option<u32>,
    pub ammo_in_clip: HashMap<u32, u32>,
    pub picked_up_refs: HashSet<u32>,
    pub container_contents: HashMap<u32, Vec<InventoryItem>>,
    pub dead_actors: HashSet<u32>,
    pub actor_loot: HashMap<u32, Vec<InventoryItem>>,
    pub quests: Vec<QuestProgress>,
    pub talked_to_npcs: HashSet<u32>,
    pub geckos_killed: u32,
    /// Runtime `GLOB` values modified by `SCDA` scripts (falls back to `EsmIndex::globals`).
    pub globals: HashMap<u32, f32>,
    /// Door/container `REFR` FormIDs unlocked via lockpicking or `Unlock` script opcode.
    pub unlocked_refs: HashSet<u32>,
    /// `REFR` FormIDs disabled via `Disable`/`MarkForDelete` script opcodes.
    pub disabled_refs: HashSet<u32>,
    /// Persistent script local variables keyed by `(owner_form_id, var_index)`.
    pub script_locals: HashMap<(u32, u16), f32>,
    /// Completed quest stages `(quest_id, stage)`.
    pub completed_stages: HashSet<(u32, i16)>,
    /// Displayed & completed quest objectives `(quest_id, obj_index)`.
    pub displayed_objectives: HashSet<(u32, i32)>,
    pub completed_objectives: HashSet<(u32, i32)>,
    /// Collected notes (`AddNote` / `GetHasNote`).
    pub notes: HashSet<u32>,
    /// Faction reputations `(fame, infamy)` keyed by `REPU` FormID.
    pub reputations: HashMap<u32, (f32, f32)>,
    /// Persistent merchant caps & trading stock keyed by merchant `NPC_` base FormID.
    pub merchant_caps: HashMap<u32, u32>,
    pub merchant_stock: HashMap<u32, Vec<InventoryItem>>,
}

impl Default for RpgState {
    fn default() -> Self {
        Self {
            hp: 120.0,
            max_hp: 120.0,
            ap: 85.0,
            max_ap: 85.0,
            level: 1,
            xp: 0,
            xp_next: 200,
            caps: 50,
            special: [5, 5, 5, 5, 5, 5, 5],
            inventory: Vec::new(),
            equipped_weapon: None,
            equipped_armor: None,
            ammo_in_clip: HashMap::new(),
            picked_up_refs: HashSet::new(),
            container_contents: HashMap::new(),
            dead_actors: HashSet::new(),
            actor_loot: HashMap::new(),
            quests: Vec::new(),
            talked_to_npcs: HashSet::new(),
            geckos_killed: 0,
            globals: HashMap::new(),
            unlocked_refs: HashSet::new(),
            disabled_refs: HashSet::new(),
            script_locals: HashMap::new(),
            completed_stages: HashSet::new(),
            displayed_objectives: HashSet::new(),
            completed_objectives: HashSet::new(),
            notes: HashSet::new(),
            reputations: HashMap::new(),
            merchant_caps: HashMap::new(),
            merchant_stock: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum UseItemOutcome {
    EquippedWeapon(String),
    UnequippedWeapon(String),
    EquippedArmor(String),
    UnequippedArmor(String),
    Healed { name: String, amount: f32 },
    NoOp(String),
}

impl RpgState {
    /// Initialize a new Courier save with authentic Goodsprings starter gear resolved from `EsmIndex`.
    pub fn new_game(esm: &EsmIndex) -> Self {
        let mut s = Self::default();

        // Starter weapons: 9mm Pistol (equipped) + Varmint Rifle in pack
        let mut primary_weap: Option<u32> = None;
        if let Some(pistol) = esm
            .find_weapon_by_edid("WeapNV9mmPistol")
            .or_else(|| esm.find_weapon_by_edid("Weap10mmPistol"))
        {
            s.add_item(esm, pistol.form_id, 1);
            let clip = (pistol.clip_size as u32).max(8);
            s.ammo_in_clip.insert(pistol.form_id, clip);
            primary_weap = Some(pistol.form_id);
            if let Some(ammo_id) = esm.resolve_weapon_ammo(pistol) {
                s.add_item(esm, ammo_id, 52);
            }
        }
        if let Some(rifle) = esm.find_weapon_by_edid("WeapNVVarmintRifle") {
            s.add_item(esm, rifle.form_id, 1);
            let clip = (rifle.clip_size as u32).max(5);
            s.ammo_in_clip.insert(rifle.form_id, clip);
            if primary_weap.is_none() {
                primary_weap = Some(rifle.form_id);
            }
            if let Some(ammo_id) = esm.resolve_weapon_ammo(rifle) {
                s.add_item(esm, ammo_id, 30);
            }
        }
        s.equipped_weapon = primary_weap;

        // Starter armor: Armored Vault 21 Jumpsuit or Leather Armor + Vault 21 Jumpsuit
        if let Some(armored) = esm
            .find_armor_by_edid("MS03VaultSuit21Armored")
            .or_else(|| esm.find_armor_by_edid("ArmorLeather"))
        {
            s.add_item(esm, armored.form_id, 1);
            s.equipped_armor = Some(armored.form_id);
        }
        if let Some(suit) = esm.find_armor_by_edid("VaultSuit21") {
            s.add_item(esm, suit.form_id, 1);
            if s.equipped_armor.is_none() {
                s.equipped_armor = Some(suit.form_id);
            }
        }

        // Starter aid: 3 Stimpaks + 2 Purified Water + 5 Bobby Pins (for XLOC lockpicking!)
        if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
            s.add_item(esm, stim.form_id, 3);
        }
        if let Some(water) = esm.find_alch_by_edid("WaterPurified") {
            s.add_item(esm, water.form_id, 2);
        }
        let bobby_id = esm
            .find_misc_by_edid("BobbyPin")
            .map(|m| m.form_id)
            .unwrap_or(BOBBY_PIN_FORM_ID);
        s.add_item(esm, bobby_id, 5);

        // Seed runtime globals from FalloutNV.esm GLOB defaults
        for (&gid, glob) in &esm.globals {
            s.globals.insert(gid, glob.value);
        }

        // Starter Goodsprings quests resolved from FalloutNV.esm QUST records
        if let Some(q) = esm.find_quest_by_edid("VCG01") {
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "Ain't That a Kick in the Head".to_string()
                },
                stage: 10,
                completed: false,
                objective: "Talk to Doc Mitchell, then exit to Goodsprings.".to_string(),
            });
        }
        if let Some(q) = esm.find_quest_by_edid("VCG02") {
            let obj = q
                .objectives
                .iter()
                .find(|o| o.text.to_ascii_lowercase().contains("gecko"))
                .or_else(|| q.objectives.first())
                .map(|o| o.text.clone())
                .unwrap_or_else(|| "Talk to Sunny Smiles and hunt Geckos at Goodsprings Source.".to_string());
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "Back in the Saddle".to_string()
                },
                stage: 5,
                completed: false,
                objective: obj,
            });
        }
        if let Some(q) = esm.find_quest_by_edid("VMQ01") {
            let obj = q
                .objectives
                .first()
                .map(|o| o.text.clone())
                .unwrap_or_else(|| "Ask around Goodsprings about the men who attacked you.".to_string());
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "They Went That-a-Way".to_string()
                },
                stage: 10,
                completed: false,
                objective: obj,
            });
        }

        s
    }

    pub fn item_category(&self, esm: &EsmIndex, form_id: u32) -> ItemCategory {
        if esm.weapons.contains_key(&form_id) {
            ItemCategory::Weapons
        } else if esm.armors.contains_key(&form_id) {
            ItemCategory::Apparel
        } else if esm.alchs.contains_key(&form_id) {
            ItemCategory::Aid
        } else if esm.ammos.contains_key(&form_id) {
            ItemCategory::Ammo
        } else {
            ItemCategory::Misc
        }
    }

    pub fn add_item(&mut self, esm: &EsmIndex, form_id: u32, count: u32) {
        if count == 0 {
            return;
        }
        // Bottle Caps (Caps001, 0x0000000F) go directly into `self.caps`.
        let is_caps = form_id == 0x0000_000f
            || esm
                .miscs
                .get(&form_id)
                .map(|m| m.edid.eq_ignore_ascii_case("Caps001"))
                .unwrap_or(false);
        if is_caps {
            self.caps = self.caps.saturating_add(count);
            return;
        }
        if let Some(existing) = self.inventory.iter_mut().find(|it| it.form_id == form_id) {
            existing.count = existing.count.saturating_add(count);
        } else {
            self.inventory.push(InventoryItem { form_id, count });
        }
    }

    pub fn remove_item(&mut self, form_id: u32, count: u32) -> bool {
        if count == 0 {
            return true;
        }
        let Some(pos) = self.inventory.iter().position(|it| it.form_id == form_id) else {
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

    pub fn item_count(&self, form_id: u32) -> u32 {
        if form_id == 0x0000_000f {
            return self.caps;
        }
        self.inventory
            .iter()
            .find(|it| it.form_id == form_id)
            .map(|it| it.count)
            .unwrap_or(0)
    }

    pub fn get_global(&self, esm: &EsmIndex, form_id: u32) -> f32 {
        if let Some(&v) = self.globals.get(&form_id) {
            return v;
        }
        esm.globals.get(&form_id).map(|g| g.value).unwrap_or(0.0)
    }

    pub fn bobby_pin_form_id(&self, esm: &EsmIndex) -> u32 {
        esm.find_misc_by_edid("BobbyPin")
            .map(|m| m.form_id)
            .unwrap_or(BOBBY_PIN_FORM_ID)
    }

    pub fn bobby_pin_count(&self, esm: &EsmIndex) -> u32 {
        let fid = self.bobby_pin_form_id(esm);
        self.item_count(fid)
    }

    pub fn consume_bobby_pin(&mut self, esm: &EsmIndex) -> bool {
        let fid = self.bobby_pin_form_id(esm);
        self.remove_item(fid, 1)
    }

    pub fn max_weight(&self) -> f32 {
        150.0 + (self.special[0] as f32) * 10.0
    }

    pub fn carry_weight(&self, esm: &EsmIndex) -> f32 {
        self.inventory
            .iter()
            .map(|it| esm.item_weight(it.form_id) * it.count as f32)
            .sum()
    }

    pub fn player_dt(&self, esm: &EsmIndex) -> f32 {
        self.equipped_armor
            .and_then(|id| esm.armors.get(&id))
            .map(|a| a.dt)
            .unwrap_or(0.0)
    }

    /// Equip weapon/armor or consume an Aid item.
    pub fn equip_or_use(&mut self, esm: &EsmIndex, form_id: u32) -> UseItemOutcome {
        let name = esm.item_display_name(form_id);
        if let Some(weap) = esm.weapons.get(&form_id) {
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
                return UseItemOutcome::UnequippedWeapon(name);
            }
            self.equipped_weapon = Some(form_id);
            let clip_cap = (weap.clip_size as u32).max(1);
            if !weap.is_melee() && !self.ammo_in_clip.contains_key(&form_id) {
                // Auto-chamber from reserve ammo if available
                let loaded = if let Some(ammo_id) = esm.resolve_weapon_ammo(weap) {
                    let avail = self.item_count(ammo_id);
                    let take = avail.min(clip_cap);
                    if take > 0 {
                        self.remove_item(ammo_id, take);
                    }
                    take
                } else {
                    clip_cap
                };
                self.ammo_in_clip.insert(form_id, loaded);
            }
            return UseItemOutcome::EquippedWeapon(name);
        }
        if esm.armors.contains_key(&form_id) {
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
                return UseItemOutcome::UnequippedArmor(name);
            }
            self.equipped_armor = Some(form_id);
            return UseItemOutcome::EquippedArmor(name);
        }
        if let Some(alch) = esm.alchs.get(&form_id) {
            let heal = if alch.heal_hp > 0.0 {
                alch.heal_hp
            } else {
                15.0
            };
            if self.remove_item(form_id, 1) {
                let before = self.hp;
                self.hp = (self.hp + heal).min(self.max_hp);
                return UseItemOutcome::Healed {
                    name,
                    amount: (self.hp - before).max(0.0),
                };
            }
        }
        UseItemOutcome::NoOp(name)
    }

    pub fn equipped_weapon_ammo_status(&self, esm: &EsmIndex) -> Option<(String, u32, u32, bool)> {
        let wid = self.equipped_weapon?;
        let weap = esm.weapons.get(&wid)?;
        let name = if !weap.full_name.is_empty() {
            weap.full_name.clone()
        } else {
            weap.edid.clone()
        };
        if weap.is_melee() {
            return Some((name, 0, 0, true));
        }
        let in_clip = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        let reserve = esm
            .resolve_weapon_ammo(weap)
            .map(|aid| self.item_count(aid))
            .unwrap_or(0);
        Some((name, in_clip, reserve, false))
    }

    /// Consume 1 round from equipped weapon (returns `true` if allowed to fire).
    pub fn consume_equipped_shot(&mut self, esm: &EsmIndex) -> bool {
        let Some(wid) = self.equipped_weapon else {
            return true; // Unarmed punch
        };
        let Some(weap) = esm.weapons.get(&wid) else {
            return true;
        };
        if weap.is_melee() {
            return true;
        }
        let entry = self.ammo_in_clip.entry(wid).or_insert(0);
        if *entry > 0 {
            *entry -= 1;
            true
        } else {
            false
        }
    }

    /// Reload equipped weapon from matching reserve ammo. Returns rounds loaded (`0` if already full or empty reserve).
    pub fn reload_equipped(&mut self, esm: &EsmIndex) -> u32 {
        let Some(wid) = self.equipped_weapon else {
            return 0;
        };
        let Some(weap) = esm.weapons.get(&wid) else {
            return 0;
        };
        if weap.is_melee() {
            return 0;
        }
        let clip_cap = (weap.clip_size as u32).max(1);
        let cur = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        if cur >= clip_cap {
            return 0;
        }
        let need = clip_cap - cur;
        let Some(ammo_id) = esm.resolve_weapon_ammo(weap) else {
            return 0;
        };
        let avail = self.item_count(ammo_id);
        let load = need.min(avail);
        if load > 0 {
            self.remove_item(ammo_id, load);
            self.ammo_in_clip.insert(wid, cur + load);
        }
        load
    }

    /// Award XP and handle level-up progression. Returns toast message if leveled up.
    pub fn award_xp(&mut self, amount: u32) -> Option<String> {
        self.xp = self.xp.saturating_add(amount);
        let mut leveled = false;
        while self.xp >= self.xp_next {
            self.xp -= self.xp_next;
            self.level += 1;
            self.xp_next = self.level * 200;
            self.max_hp += 15.0;
            self.max_ap += 5.0;
            self.hp = self.max_hp;
            self.ap = self.max_ap;
            leveled = true;
        }
        if leveled {
            Some(format!("LEVEL UP! Level {}", self.level))
        } else {
            None
        }
    }

    pub fn ensure_container_initialized(&mut self, cont: &ContainerInstance) -> &mut Vec<InventoryItem> {
        self.container_contents
            .entry(cont.form_id)
            .or_insert_with(|| {
                cont.initial_items
                    .iter()
                    .map(|&(form_id, count)| InventoryItem { form_id, count })
                    .collect()
            })
    }

    pub fn ensure_actor_loot_initialized(&mut self, actor: &ActorInstance) -> &mut Vec<InventoryItem> {
        self.actor_loot.entry(actor.form_id).or_insert_with(|| {
            actor
                .loot_items
                .iter()
                .map(|&(form_id, count)| InventoryItem { form_id, count })
                .collect()
        })
    }

    /// Update quest progression when speaking to an NPC. Returns optional quest update toast.
    pub fn on_talked_to_npc(&mut self, npc_base_id: u32, npc_name: &str) -> Option<String> {
        self.talked_to_npcs.insert(npc_base_id);
        let lower = npc_name.to_ascii_lowercase();
        if lower.contains("doc mitchell") {
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG01")) {
                if q.stage < 50 && !q.completed {
                    q.stage = 50;
                    q.objective = "Exit Doc Mitchell's House into Goodsprings.".to_string();
                    return Some(format!("Quest Updated: {}", q.title));
                }
            }
        } else if lower.contains("sunny smiles") {
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                if q.stage < 30 && !q.completed {
                    q.stage = 30;
                    q.objective = "Travel to Goodsprings Source and clear out the Geckos.".to_string();
                    return Some(format!("Quest Updated: {}", q.title));
                }
            }
        } else if lower.contains("trudy") || lower.contains("easy pete") || lower.contains("victor") {
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMQ01")) {
                if q.stage < 20 && !q.completed {
                    q.stage = 20;
                    q.objective = "Follow the trail south toward Primm and Novac.".to_string();
                    return Some(format!("Quest Updated: {}", q.title));
                }
            }
        }
        None
    }

    /// Update quest progression when entering a new cell.
    pub fn on_entered_cell(&mut self, cell_name: &str) -> Option<String> {
        let lower = cell_name.to_ascii_lowercase();
        if lower.contains("goodsprings") && !lower.contains("mitchell") {
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG01")) {
                if !q.completed {
                    q.stage = 100;
                    q.completed = true;
                    q.objective = "Completed: Stepped out into the Mojave Wasteland.".to_string();
                    return Some(format!("Quest Completed: {}", q.title));
                }
            }
        }
        None
    }

    /// Update quest progression when defeating an enemy.
    pub fn on_actor_killed(&mut self, actor_name: &str) -> Option<String> {
        if actor_name.to_ascii_lowercase().contains("gecko") {
            self.geckos_killed += 1;
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                if !q.completed {
                    q.stage = 100;
                    q.completed = true;
                    q.objective = format!(
                        "Completed: Defeated {} Gecko(s) around Goodsprings Source.",
                        self.geckos_killed
                    );
                    return Some(format!("Quest Completed: {}", q.title));
                }
            }
        }
        None
    }

    pub fn build_condition_context(
        &self,
        speaker_base_id: u32,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        current_cell_id: Option<u32>,
    ) -> ConditionContext {
        let mut quest_stages = HashMap::new();
        let mut running_quests = HashSet::new();
        let mut completed_stages = self.completed_stages.clone();
        for q in &self.quests {
            quest_stages.insert(q.quest_id, q.stage);
            if !q.completed {
                running_quests.insert(q.quest_id);
            }
            if q.stage > 0 {
                completed_stages.insert((q.quest_id, q.stage));
            }
        }
        let mut item_counts = HashMap::new();
        item_counts.insert(0x0000_000f, self.caps);
        for it in &self.inventory {
            item_counts.insert(it.form_id, it.count);
        }
        let mut actor_values = HashMap::new();
        actor_values.insert(16, self.hp); // Health
        for (i, &val) in self.special.iter().enumerate() {
            actor_values.insert(5 + i as u32, val as f32);
        }
        ConditionContext {
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            current_cell_id,
            quest_stages,
            completed_stages,
            running_quests,
            dead_actors: self.dead_actors.clone(),
            globals: self.globals.clone(),
            actor_values,
            item_counts,
        }
    }
}

/// Selectable player dialogue option in `DialogueSession`.
#[derive(Clone, Debug)]
pub struct DialogueChoice {
    pub dial_id: u32,
    pub info_idx: Option<usize>,
    pub prompt: String,
    pub is_goodbye: bool,
    pub is_barter_shortcut: bool,
}

/// Result of selecting a dialogue option (includes any `SCDA` result-script side effects).
#[derive(Clone, Debug, Default)]
pub struct DialogueSelectOutcome {
    pub closed: bool,
    pub open_barter_discount: Option<i32>,
    pub script_report: ScriptExecReport,
}

/// Active branching dialogue conversation driven directly by `FalloutNV.esm` `DIAL`/`INFO` records.
#[derive(Clone, Debug)]
pub struct DialogueSession {
    pub speaker_name: String,
    pub speaker_ref_id: u32,
    pub speaker_base_id: u32,
    pub speaker_race_id: Option<u32>,
    pub speaker_is_creature: bool,
    pub speaker_is_merchant: bool,
    pub cell_form_id: Option<u32>,
    pub current_pages: Vec<String>,
    pub current_page: usize,
    pub current_linked: Vec<u32>,
    pub choices: Vec<DialogueChoice>,
    pub selected: usize,
    pub visited_dials: HashSet<u32>,
}

impl DialogueSession {
    pub fn start(
        esm: &EsmIndex,
        rpg: &RpgState,
        speaker_base_id: u32,
        speaker_name: &str,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        cell_form_id: Option<u32>,
    ) -> Self {
        let db = esm.dialogue();
        let ctx = rpg.build_condition_context(
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            cell_form_id,
        );

        let mut greeting_pages = Vec::new();
        let mut greeting_linked = Vec::new();

        if let Some(indices) = db.speaker_infos.get(&speaker_base_id) {
            // Rank GREETING infos: prefer condition-passing, non-combat/non-gunfight greetings with
            // rich authentic text!
            let mut best: Option<(i32, &DialogueInfo)> = None;
            for &idx in indices {
                let info = &db.infos[idx];
                let Some(topic) = db.topics.get(&info.dial_id) else {
                    continue;
                };
                if !topic.edid.eq_ignore_ascii_case("GREETING") {
                    continue;
                }
                let cleaned_first = strip_dialogue_stage_tags(&info.responses[0]);
                if cleaned_first.is_empty() {
                    continue;
                }
                let mut score = 0i32;
                let cond_ok = eval_conditions(&info.conditions, &ctx, true);
                if cond_ok {
                    score += 50;
                }
                // Prefer greetings with fewer complex unknown conditions (general/default greetings)
                score -= (info.conditions.len() as i32) * 4;
                // Avoid combat/endgame/test greetings when calmer default greetings exist
                let lower = cleaned_first.to_ascii_lowercase();
                if lower.contains("gunfight")
                    || lower.contains("powder gang")
                    || lower.contains("after this is over")
                    || lower.contains("word. i want you to say")
                    || lower.contains("relax")
                    || lower.contains("finish these tests")
                {
                    score -= 40;
                }
                if !info.linked_topics.is_empty() {
                    score += 12;
                }
                if cleaned_first.len() >= 24 && cleaned_first.len() <= 240 {
                    score += 10;
                }
                if best.map(|(bs, _)| score > bs).unwrap_or(true) {
                    best = Some((score, info));
                }
            }

            if let Some((_, info)) = best {
                greeting_pages = info
                    .responses
                    .iter()
                    .map(|r| strip_dialogue_stage_tags(r))
                    .filter(|s| !s.is_empty())
                    .collect();
                greeting_linked = info.linked_topics.clone();
            }
        }

        if greeting_pages.is_empty() {
            greeting_pages.push(format!(
                "Howdy, traveler. Stay safe out there in the Mojave."
            ));
        }

        let speaker_is_merchant = esm
            .npcs
            .get(&speaker_base_id)
            .map(|n| n.is_merchant())
            .unwrap_or(false);

        let mut session = Self {
            speaker_name: speaker_name.to_string(),
            speaker_ref_id: speaker_base_id,
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            speaker_is_merchant,
            cell_form_id,
            current_pages: greeting_pages,
            current_page: 0,
            current_linked: greeting_linked,
            choices: Vec::new(),
            selected: 0,
            visited_dials: HashSet::new(),
        };
        session.rebuild_choices(esm, rpg);
        session
    }

    pub fn with_speaker_ref(mut self, ref_id: u32) -> Self {
        self.speaker_ref_id = ref_id;
        self
    }

    pub fn current_text(&self) -> &str {
        self.current_pages
            .get(self.current_page)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn has_more_pages(&self) -> bool {
        self.current_page + 1 < self.current_pages.len()
    }

    pub fn advance_page(&mut self) -> bool {
        if self.has_more_pages() {
            self.current_page += 1;
            true
        } else {
            false
        }
    }

    /// Choose the currently highlighted topic (legacy non-mutating wrapper).
    pub fn choose_selected(&mut self, esm: &EsmIndex, rpg: &RpgState) -> bool {
        if self.has_more_pages() {
            self.current_page += 1;
            return false;
        }
        let Some(choice) = self.choices.get(self.selected).cloned() else {
            return true;
        };
        if choice.is_goodbye || choice.is_barter_shortcut {
            return true;
        }
        let db = esm.dialogue();
        if let Some(idx) = choice.info_idx {
            if let Some(info) = db.infos.get(idx) {
                self.visited_dials.insert(choice.dial_id);
                let pages: Vec<String> = info
                    .responses
                    .iter()
                    .map(|r| strip_dialogue_stage_tags(r))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !pages.is_empty() {
                    self.current_pages = pages;
                    self.current_page = 0;
                }
                self.current_linked = info.linked_topics.clone();
                self.rebuild_choices(esm, rpg);
                return false;
            }
        }
        true
    }

    /// Choose the currently highlighted topic and execute its compiled `INFO` `SCDA` result scripts
    /// against `rpg` (handling `ShowBarterMenu`, healing, quest stages, XP, items/caps, unlocks).
    pub fn choose_selected_with_scripts(
        &mut self,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        current_hour: f32,
    ) -> DialogueSelectOutcome {
        if self.has_more_pages() {
            self.current_page += 1;
            return DialogueSelectOutcome::default();
        }
        let Some(choice) = self.choices.get(self.selected).cloned() else {
            return DialogueSelectOutcome {
                closed: true,
                ..Default::default()
            };
        };
        if choice.is_goodbye {
            return DialogueSelectOutcome {
                closed: true,
                ..Default::default()
            };
        }
        if choice.is_barter_shortcut {
            return DialogueSelectOutcome {
                closed: true,
                open_barter_discount: Some(0),
                script_report: ScriptExecReport::default(),
            };
        }
        let db = esm.dialogue();
        if let Some(idx) = choice.info_idx {
            if let Some(info) = db.infos.get(idx) {
                let mut combined = ScriptExecReport::default();
                let ctx = ScriptContext {
                    owner_id: info.form_id,
                    self_ref_id: self.speaker_ref_id,
                    self_base_id: self.speaker_base_id,
                    current_cell_id: self.cell_form_id,
                    current_hour,
                    block_filter: None,
                    rng_seed: info.form_id ^ 0xA5A5_1234,
                };
                for compiled in &info.result_scripts {
                    let rep = ScriptVm::execute_compiled(compiled, esm, rpg, &ctx);
                    combined.merge(rep);
                }

                self.visited_dials.insert(choice.dial_id);
                let pages: Vec<String> = info
                    .responses
                    .iter()
                    .map(|r| strip_dialogue_stage_tags(r))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !pages.is_empty() {
                    self.current_pages = pages;
                    self.current_page = 0;
                }
                self.current_linked = info.linked_topics.clone();
                self.rebuild_choices(esm, rpg);

                let open_barter_discount = combined.open_barter_discount;
                return DialogueSelectOutcome {
                    closed: open_barter_discount.is_some(),
                    open_barter_discount,
                    script_report: combined,
                };
            }
        }
        DialogueSelectOutcome {
            closed: true,
            ..Default::default()
        }
    }

    fn rebuild_choices(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        let db = esm.dialogue();
        let ctx = rpg.build_condition_context(
            self.speaker_base_id,
            self.speaker_race_id,
            self.speaker_is_creature,
            self.cell_form_id,
        );

        let mut choices = Vec::new();
        let mut seen_prompts: HashSet<String> = HashSet::new();

        // Helper to resolve the best matching INFO for a topic & current speaker
        let pick_info_for_topic = |dial_id: u32| -> Option<(usize, String)> {
            let topic = db.topics.get(&dial_id)?;
            if topic.dialogue_type != 0 || topic.form_id < 0x100 {
                return None;
            }
            if topic.edid.eq_ignore_ascii_case("GREETING")
                || topic.edid.to_ascii_uppercase().starts_with("PLAYER")
            {
                return None;
            }
            let info_list = db.topic_infos.get(&dial_id)?;
            let mut best: Option<(i32, usize, String)> = None;
            for &idx in info_list {
                let info = &db.infos[idx];
                // Must match this speaker (either explicitly GetIsID == speaker or generic)
                if let Some(spk) = info.speaker_id {
                    if spk != self.speaker_base_id {
                        continue;
                    }
                } else {
                    continue;
                }
                let prompt = info
                    .prompt_override
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&topic.full_name)
                    .trim()
                    .to_string();
                if prompt.is_empty()
                    || prompt.starts_with("VCG")
                    || prompt.starts_with("VFreeform")
                    || prompt.starts_with("VMS")
                    || prompt == "<Doc Outro>"
                {
                    continue;
                }
                let ok = eval_conditions(&info.conditions, &ctx, true);
                let mut score = if ok { 100 } else { 0 };
                score -= (info.conditions.len() as i32) * 3;
                if best.as_ref().map(|(bs, _, _)| score > *bs).unwrap_or(true) {
                    best = Some((score, idx, prompt));
                }
            }
            best.map(|(_, idx, p)| (idx, p))
        };

        // 1. Linked follow-up topics (`TCLT`) from the current response first
        for &dial_id in &self.current_linked {
            if let Some((info_idx, prompt)) = pick_info_for_topic(dial_id) {
                let key = prompt.to_ascii_lowercase();
                if seen_prompts.insert(key) {
                    choices.push(DialogueChoice {
                        dial_id,
                        info_idx: Some(info_idx),
                        prompt,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                    });
                }
            }
        }

        // 2. Top-level topics (`DATA[1] & 0x02`) spoken by this NPC
        if let Some(indices) = db.speaker_infos.get(&self.speaker_base_id) {
            let mut candidate_dials: Vec<u32> = Vec::new();
            let mut seen_dials = HashSet::new();
            for &idx in indices {
                let dial_id = db.infos[idx].dial_id;
                if !seen_dials.insert(dial_id) {
                    continue;
                }
                if let Some(topic) = db.topics.get(&dial_id) {
                    if topic.dialogue_type == 0
                        && topic.is_top_level()
                        && topic.form_id >= 0x100
                        && !topic.edid.eq_ignore_ascii_case("GREETING")
                    {
                        candidate_dials.push(dial_id);
                    }
                }
            }
            // Fallback if NPC has no flagged top-level topics: collect clean dialogue_type==0 topics
            if candidate_dials.is_empty() && choices.is_empty() {
                for &idx in indices {
                    let dial_id = db.infos[idx].dial_id;
                    if seen_dials.contains(&dial_id) {
                        if let Some(topic) = db.topics.get(&dial_id) {
                            if topic.dialogue_type == 0
                                && topic.form_id >= 0x100
                                && !topic.edid.eq_ignore_ascii_case("GREETING")
                                && !topic.full_name.is_empty()
                                && !topic.full_name.starts_with("PLAYER ")
                                && !candidate_dials.contains(&dial_id)
                            {
                                candidate_dials.push(dial_id);
                            }
                        }
                    }
                }
            }

            // Sort unvisited before visited, then by FormID for deterministic order
            candidate_dials.sort_by_key(|&id| (self.visited_dials.contains(&id), id));

            for dial_id in candidate_dials {
                if choices.len() >= 7 {
                    break;
                }
                if let Some((info_idx, prompt)) = pick_info_for_topic(dial_id) {
                    let key = prompt.to_ascii_lowercase();
                    if seen_prompts.insert(key) {
                        choices.push(DialogueChoice {
                            dial_id,
                            info_idx: Some(info_idx),
                            prompt,
                            is_goodbye: false,
                            is_barter_shortcut: false,
                        });
                    }
                }
            }
        }

        // If this NPC is a merchant (`AIDT` barter services) and no choice triggers `ShowBarterMenu`,
        // surface a clean `[Barter]` topic so the player can always trade with merchants.
        if self.speaker_is_merchant {
            let has_barter = choices.iter().any(|c| {
                let p = c.prompt.to_ascii_lowercase();
                p.contains("for sale") || p.contains("barter") || p.contains("supplies")
            });
            if !has_barter {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        prompt: "[Barter] Let's see what you have for sale.".to_string(),
                        is_goodbye: false,
                        is_barter_shortcut: true,
                    },
                );
            }
        }

        // Always provide a clean exit option
        choices.push(DialogueChoice {
            dial_id: 0,
            info_idx: None,
            prompt: "[Goodbye]".to_string(),
            is_goodbye: true,
            is_barter_shortcut: false,
        });

        self.choices = choices;
        self.selected = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorAiState {
    Idle,
    Chase,
    Attack,
    Dead,
}

/// Live per-frame actor combat/AI state synced 1:1 with `scene.actors`.
#[derive(Clone, Debug)]
pub struct ActorRuntime {
    pub form_id: u32,
    pub hp: f32,
    pub max_hp: f32,
    pub hostile: bool,
    pub state: ActorAiState,
    pub pos: Vec3,
    pub home_pos: Vec3,
    pub yaw_rad: f32,
    pub death_pitch: f32,
    pub attack_cooldown: f32,
    pub hurt_flash: f32,
    pub world_aabb: Aabb,
    pub kf_animated: bool,
}

/// Lightweight render pose passed into `openbryo-gfx::Renderer` per actor.
#[derive(Clone, Copy, Debug)]
pub struct ActorRenderPose {
    pub translation: Vec3,
    pub yaw_rad: f32,
    pub death_pitch: f32,
    pub alive: bool,
    pub world_aabb: Aabb,
    pub kf_animated: bool,
}

impl ActorRuntime {
    pub fn from_scene_actors(actors: &[ActorInstance], rpg: &RpgState) -> Vec<Self> {
        actors
            .iter()
            .map(|a| {
                let is_dead = rpg.dead_actors.contains(&a.form_id);
                // Extract yaw from actor's initial rotation matrix (+Y forward -> rotated XY)
                let fwd = a.transform.rotation.mul_vec3(Vec3::Y);
                let yaw_rad = fwd.x.atan2(fwd.y);
                Self {
                    form_id: a.form_id,
                    hp: if is_dead { 0.0 } else { a.max_hp },
                    max_hp: a.max_hp,
                    hostile: a.hostile_by_default && !is_dead,
                    state: if is_dead {
                        ActorAiState::Dead
                    } else {
                        ActorAiState::Idle
                    },
                    pos: a.transform.translation,
                    home_pos: a.transform.translation,
                    yaw_rad,
                    death_pitch: if is_dead {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    },
                    attack_cooldown: 0.4,
                    hurt_flash: 0.0,
                    world_aabb: a.aabb,
                    kf_animated: false,
                }
            })
            .collect()
    }

    pub fn to_render_pose(&self) -> ActorRenderPose {
        ActorRenderPose {
            translation: self.pos,
            yaw_rad: self.yaw_rad,
            death_pitch: self.death_pitch,
            alive: self.state != ActorAiState::Dead,
            world_aabb: self.world_aabb,
            kf_animated: self.kf_animated,
        }
    }

    fn update_aabb(&mut self, actor: &ActorInstance) {
        let rot = Mat3::from_refr_euler(self.death_pitch, 0.0, self.yaw_rad);
        let xf = Transform {
            translation: self.pos,
            rotation: rot,
            scale: actor.transform.scale,
        };
        let local = actor.local_aabb;
        let corners = [
            Vec3::new(local.min.x, local.min.y, local.min.z),
            Vec3::new(local.max.x, local.min.y, local.min.z),
            Vec3::new(local.min.x, local.max.y, local.min.z),
            Vec3::new(local.max.x, local.max.y, local.min.z),
            Vec3::new(local.min.x, local.min.y, local.max.z),
            Vec3::new(local.max.x, local.min.y, local.max.z),
            Vec3::new(local.min.x, local.max.y, local.max.z),
            Vec3::new(local.max.x, local.max.y, local.max.z),
        ];
        let mut out = Aabb::EMPTY;
        for c in corners {
            out.expand(xf.transform_point(c));
        }
        self.world_aabb = out;
    }
}

#[derive(Clone, Debug, Default)]
pub struct CombatTickEvents {
    pub player_damage_taken: f32,
    pub attacker_name: Option<String>,
}

/// Advance all scene actors' AI (`Idle` / `Chase` / `Attack` / `Dead`) for one frame.
pub fn step_actors_ai(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
) -> CombatTickEvents {
    let dt = dt.clamp(0.0001, 0.05);
    let mut events = CombatTickEvents::default();

    const AGGRO_RANGE: f32 = 900.0;
    const ATTACK_RANGE: f32 = 125.0;
    const CHASE_SPEED: f32 = 175.0;

    for (actor, rt) in actors.iter().zip(runtimes.iter_mut()) {
        if rt.hurt_flash > 0.0 {
            rt.hurt_flash = (rt.hurt_flash - dt * 3.0).max(0.0);
        }
        if rt.attack_cooldown > 0.0 {
            rt.attack_cooldown = (rt.attack_cooldown - dt).max(0.0);
        }

        if rt.state == ActorAiState::Dead {
            if rt.death_pitch < std::f32::consts::FRAC_PI_2 {
                rt.death_pitch = (rt.death_pitch + dt * 4.5).min(std::f32::consts::FRAC_PI_2);
                rt.update_aabb(actor);
            }
            continue;
        }

        if !rt.hostile {
            continue;
        }

        let to_player = player_foot_pos.sub(rt.pos);
        let horiz_dist = (to_player.x * to_player.x + to_player.y * to_player.y).sqrt();
        let total_dist = to_player.length();

        if total_dist > AGGRO_RANGE * 1.5 {
            rt.state = ActorAiState::Idle;
            continue;
        }

        if total_dist <= AGGRO_RANGE || rt.state != ActorAiState::Idle {
            if horiz_dist > 1e-3 {
                rt.yaw_rad = to_player.x.atan2(to_player.y);
            }

            if horiz_dist <= ATTACK_RANGE && to_player.z.abs() < 120.0 {
                rt.state = ActorAiState::Attack;
                if rt.attack_cooldown <= 0.0 {
                    let dmg = compute_damage(actor.attack_damage, player_dt, false);
                    events.player_damage_taken += dmg;
                    events.attacker_name = Some(actor.name.clone());
                    rt.attack_cooldown = 1.25;
                }
            } else {
                rt.state = ActorAiState::Chase;
                let step = (CHASE_SPEED * dt).min((horiz_dist - ATTACK_RANGE * 0.75).max(0.0));
                if step > 1e-3 && horiz_dist > 1e-3 {
                    let nx = to_player.x / horiz_dist;
                    let ny = to_player.y / horiz_dist;
                    let target = Vec3::new(rt.pos.x + nx * step, rt.pos.y + ny * step, rt.pos.z);
                    let resolved = collider.resolve_capsule_horizontal(target, 24.0, 90.0, 28.0);
                    let gz = collider
                        .ground_height_below(resolved.x, resolved.y, rt.pos.z + 48.0, 240.0)
                        .map(|(z, _)| z)
                        .or_else(|| collider.terrain().sample(resolved.x, resolved.y))
                        .unwrap_or(rt.pos.z);
                    rt.pos = Vec3::new(resolved.x, resolved.y, gz);
                    rt.update_aabb(actor);
                }
            }
        }
    }

    events
}

#[derive(Clone, Debug)]
pub struct ShotHit {
    pub actor_idx: usize,
    pub actor_name: String,
    pub damage: f32,
    pub headshot: bool,
    pub killed: bool,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
}

/// Perform a hitscan weapon shot (or melee strike) from `origin` along unit `dir`.
/// Bullets stop on walls/rocks/terrain via `scene.collider.raycast_distance`.
#[allow(clippy::too_many_arguments)]
pub fn fire_hitscan_shot(
    origin: Vec3,
    dir: Vec3,
    base_dmg: f32,
    max_range: f32,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Option<ShotHit> {
    let wall_dist = scene
        .collider
        .raycast_distance(origin, dir, max_range)
        .unwrap_or(max_range);

    let mut best_hit: Option<(usize, f32)> = None;
    for (idx, rt) in runtimes.iter().enumerate() {
        if rt.state == ActorAiState::Dead {
            continue;
        }
        if let Some(t) = rt.world_aabb.expanded(4.0).intersects_ray(origin, dir, wall_dist) {
            if best_hit.map(|(_, bt)| t < bt).unwrap_or(true) {
                best_hit = Some((idx, t));
            }
        }
    }

    let (actor_idx, hit_t) = best_hit?;
    let actor = &scene.actors[actor_idx];
    let rt = &mut runtimes[actor_idx];

    let hit_pt = origin.add(dir.scale(hit_t));
    let aabb_h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(16.0);
    let head_z_thresh = rt.world_aabb.max.z - aabb_h * 0.28;
    let headshot = hit_pt.z >= head_z_thresh;

    let dmg = compute_damage(base_dmg, actor.dt, headshot);
    rt.hp = (rt.hp - dmg).max(0.0);
    rt.hostile = true;
    rt.hurt_flash = 1.0;

    let mut killed = false;
    let mut xp_awarded = 0;
    let mut level_up_toast = None;
    let mut quest_toast = None;

    if rt.hp <= 0.0 {
        rt.state = ActorAiState::Dead;
        rt.hostile = false;
        killed = true;
        rpg.dead_actors.insert(actor.form_id);
        xp_awarded = 25;
        level_up_toast = rpg.award_xp(xp_awarded);
        quest_toast = rpg.on_actor_killed(&actor.name);
    }

    Some(ShotHit {
        actor_idx,
        actor_name: actor.name.clone(),
        damage: dmg,
        headshot,
        killed,
        xp_awarded,
        level_up_toast,
        quest_toast,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_dt_damage_formula_respects_floor_and_headshot_multiplier() {
        // Normal hit: 16 dmg vs 6 DT = 10
        assert!((compute_damage(16.0, 6.0, false) - 10.0).abs() < 1e-4);
        // Headshot: 10 * 2 = 20
        assert!((compute_damage(16.0, 6.0, true) - 20.0).abs() < 1e-4);
        // High DT hits 20% minimum damage floor: 16 * 0.2 = 3.2
        assert!((compute_damage(16.0, 30.0, false) - 3.2).abs() < 1e-4);
        assert!((compute_damage(16.0, 30.0, true) - 6.4).abs() < 1e-4);
    }

    #[test]
    fn rpg_state_xp_levelup_and_caps_work() {
        let mut rpg = RpgState::default();
        assert_eq!(rpg.level, 1);
        assert_eq!(rpg.max_hp, 120.0);
        rpg.hp = 60.0;
        let toast = rpg.award_xp(225);
        assert!(toast.is_some());
        assert_eq!(rpg.level, 2);
        assert_eq!(rpg.xp, 25);
        assert_eq!(rpg.max_hp, 135.0);
        assert_eq!(rpg.hp, 135.0);
    }
}
