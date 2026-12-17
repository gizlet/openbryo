//! Pure-Rust zero-dependency JSON Save/Load persistence for `RpgState` + world pose.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::EsmIndex;

use crate::rpg::{InventoryItem, Perk, QuestProgress, RpgState, GUIDED_STAGE_TALK_DOC};

pub const SAVE_FORMAT_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct SaveData {
    pub version: u32,
    pub cell_spec: String,
    pub world_edid: String,
    pub pos: [f32; 3],
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub walk_mode: bool,
    pub hour: f32,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub special: [u8; 7],
    pub tag_skills: [bool; 13],
    pub skill_points_spent: [u8; 13],
    pub perks: Vec<u8>,
    pub pending_skill_points: u32,
    pub pending_perks: u32,
    pub char_created: bool,
    pub passed_skill_checks: Vec<u32>,
    pub inventory: Vec<(u32, u32)>,
    pub equipped_weapon: Option<u32>,
    pub weapon_holstered: bool,
    pub equipped_armor: Option<u32>,
    pub ammo_in_clip: Vec<(u32, u32)>,
    pub picked_up_refs: Vec<u32>,
    pub container_contents: Vec<(u32, Vec<(u32, u32)>)>,
    pub dead_actors: Vec<u32>,
    pub actor_loot: Vec<(u32, Vec<(u32, u32)>)>,
    pub talked_to_npcs: Vec<u32>,
    pub geckos_killed: u32,
    pub guided_stage: u16,
    pub starter_kit_announced: bool,
    pub special_tuned_at_clinic: bool,
    pub quests: Vec<(u32, String, String, i16, bool, String)>,
    pub globals: Vec<(u32, f32)>,
    pub unlocked_refs: Vec<u32>,
    pub disabled_refs: Vec<u32>,
    pub script_locals: Vec<(u32, u16, f32)>,
}

impl SaveData {
    #[allow(clippy::too_many_arguments)]
    pub fn from_runtime(
        cell_spec: &str,
        world_edid: &str,
        foot_pos: [f32; 3],
        yaw_deg: f32,
        pitch_deg: f32,
        walk_mode: bool,
        hour: f32,
        rpg: &RpgState,
    ) -> Self {
        let mut ammo_in_clip: Vec<(u32, u32)> =
            rpg.ammo_in_clip.iter().map(|(&k, &v)| (k, v)).collect();
        ammo_in_clip.sort_unstable_by_key(|(k, _)| *k);

        let mut picked_up_refs: Vec<u32> = rpg.picked_up_refs.iter().copied().collect();
        picked_up_refs.sort_unstable();

        let mut dead_actors: Vec<u32> = rpg.dead_actors.iter().copied().collect();
        dead_actors.sort_unstable();

        let mut talked_to_npcs: Vec<u32> = rpg.talked_to_npcs.iter().copied().collect();
        talked_to_npcs.sort_unstable();

        let mut container_contents: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .container_contents
            .iter()
            .map(|(&cid, items)| {
                (
                    cid,
                    items.iter().map(|it| (it.form_id, it.count)).collect(),
                )
            })
            .collect();
        container_contents.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_loot: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .actor_loot
            .iter()
            .map(|(&aid, items)| {
                (
                    aid,
                    items.iter().map(|it| (it.form_id, it.count)).collect(),
                )
            })
            .collect();
        actor_loot.sort_unstable_by_key(|(k, _)| *k);

        let mut globals: Vec<(u32, f32)> = rpg.globals.iter().map(|(&k, &v)| (k, v)).collect();
        globals.sort_unstable_by_key(|(k, _)| *k);

        let mut unlocked_refs: Vec<u32> = rpg.unlocked_refs.iter().copied().collect();
        unlocked_refs.sort_unstable();

        let mut disabled_refs: Vec<u32> = rpg.disabled_refs.iter().copied().collect();
        disabled_refs.sort_unstable();

        let mut script_locals: Vec<(u32, u16, f32)> = rpg
            .script_locals
            .iter()
            .map(|(&(o, idx), &v)| (o, idx, v))
            .collect();
        script_locals.sort_unstable_by_key(|(o, idx, _)| (*o, *idx));

        let mut passed_skill_checks: Vec<u32> = rpg.passed_skill_checks.iter().copied().collect();
        passed_skill_checks.sort_unstable();
        let perks: Vec<u8> = rpg.perks.iter().map(|p| p.id()).collect();

        Self {
            version: SAVE_FORMAT_VERSION,
            cell_spec: cell_spec.to_string(),
            world_edid: world_edid.to_string(),
            pos: foot_pos,
            yaw_deg,
            pitch_deg,
            walk_mode,
            hour,
            hp: rpg.hp,
            max_hp: rpg.max_hp,
            ap: rpg.ap,
            max_ap: rpg.max_ap,
            level: rpg.level,
            xp: rpg.xp,
            xp_next: rpg.xp_next,
            caps: rpg.caps,
            special: rpg.special,
            tag_skills: rpg.tag_skills,
            skill_points_spent: rpg.skill_points_spent,
            perks,
            pending_skill_points: rpg.pending_skill_points,
            pending_perks: rpg.pending_perks,
            char_created: rpg.char_created,
            passed_skill_checks,
            inventory: rpg.inventory.iter().map(|i| (i.form_id, i.count)).collect(),
            equipped_weapon: rpg.equipped_weapon,
            weapon_holstered: rpg.weapon_holstered,
            equipped_armor: rpg.equipped_armor,
            ammo_in_clip,
            picked_up_refs,
            container_contents,
            dead_actors,
            actor_loot,
            talked_to_npcs,
            geckos_killed: rpg.geckos_killed,
            guided_stage: rpg.guided_stage,
            starter_kit_announced: rpg.starter_kit_announced,
            special_tuned_at_clinic: rpg.special_tuned_at_clinic,
            quests: rpg
                .quests
                .iter()
                .map(|q| {
                    (
                        q.quest_id,
                        q.edid.clone(),
                        q.title.clone(),
                        q.stage,
                        q.completed,
                        q.objective.clone(),
                    )
                })
                .collect(),
            globals,
            unlocked_refs,
            disabled_refs,
            script_locals,
        }
    }

    pub fn into_rpg_state(&self, esm: &EsmIndex) -> RpgState {
        let mut ammo_in_clip = HashMap::new();
        for &(k, v) in &self.ammo_in_clip {
            ammo_in_clip.insert(k, v);
        }
        let mut container_contents = HashMap::new();
        for (cid, list) in &self.container_contents {
            container_contents.insert(
                *cid,
                list.iter()
                    .map(|&(form_id, count)| InventoryItem { form_id, count })
                    .collect(),
            );
        }
        let mut actor_loot = HashMap::new();
        for (aid, list) in &self.actor_loot {
            actor_loot.insert(
                *aid,
                list.iter()
                    .map(|&(form_id, count)| InventoryItem { form_id, count })
                    .collect(),
            );
        }

        let mut globals: HashMap<u32, f32> = esm.globals.iter().map(|(&k, g)| (k, g.value)).collect();
        for &(gid, val) in &self.globals {
            globals.insert(gid, val);
        }
        let mut script_locals = HashMap::new();
        for &(owner, idx, val) in &self.script_locals {
            script_locals.insert((owner, idx), val);
        }

        RpgState {
            hp: self.hp.clamp(1.0, self.max_hp.max(1.0)),
            max_hp: self.max_hp.max(10.0),
            ap: self.ap.clamp(0.0, self.max_ap.max(1.0)),
            max_ap: self.max_ap.max(10.0),
            level: self.level.max(1),
            xp: self.xp,
            xp_next: self.xp_next.max(100),
            caps: self.caps,
            special: self.special,
            tag_skills: self.tag_skills,
            skill_points_spent: self.skill_points_spent,
            perks: self.perks.iter().filter_map(|&id| Perk::from_id(id)).collect(),
            pending_skill_points: self.pending_skill_points,
            pending_perks: self.pending_perks,
            char_created: self.char_created,
            passed_skill_checks: self
                .passed_skill_checks
                .iter()
                .copied()
                .collect::<HashSet<_>>(),
            inventory: self
                .inventory
                .iter()
                .map(|&(form_id, count)| InventoryItem { form_id, count })
                .collect(),
            equipped_weapon: self.equipped_weapon,
            weapon_holstered: self.weapon_holstered,
            equipped_armor: self.equipped_armor,
            ammo_in_clip,
            picked_up_refs: self.picked_up_refs.iter().copied().collect::<HashSet<_>>(),
            container_contents,
            dead_actors: self.dead_actors.iter().copied().collect::<HashSet<_>>(),
            actor_loot,
            quests: self
                .quests
                .iter()
                .map(|(qid, edid, title, stage, completed, objective)| QuestProgress {
                    quest_id: *qid,
                    edid: edid.clone(),
                    title: title.clone(),
                    stage: *stage,
                    completed: *completed,
                    objective: objective.clone(),
                })
                .collect(),
            guided_stage: self.guided_stage,
            starter_kit_announced: self.starter_kit_announced,
            special_tuned_at_clinic: self.special_tuned_at_clinic,
            talked_to_npcs: self.talked_to_npcs.iter().copied().collect::<HashSet<_>>(),
            geckos_killed: self.geckos_killed,
            globals,
            unlocked_refs: self.unlocked_refs.iter().copied().collect::<HashSet<_>>(),
            disabled_refs: self.disabled_refs.iter().copied().collect::<HashSet<_>>(),
            script_locals,
            completed_stages: HashSet::new(),
            displayed_objectives: HashSet::new(),
            completed_objectives: HashSet::new(),
            notes: HashSet::new(),
            reputations: HashMap::new(),
            merchant_caps: HashMap::new(),
            merchant_stock: HashMap::new(),
        }
    }

    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\n");
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"version\": {},\n  \"cell_spec\": {},\n  \"world_edid\": {},\n  \"pos\": [{:.4}, {:.4}, {:.4}],\n  \"yaw_deg\": {:.4},\n  \"pitch_deg\": {:.4},\n  \"walk_mode\": {},\n  \"hour\": {:.4},\n",
                self.version,
                json_str(&self.cell_spec),
                json_str(&self.world_edid),
                self.pos[0],
                self.pos[1],
                self.pos[2],
                self.yaw_deg,
                self.pitch_deg,
                self.walk_mode,
                self.hour,
            ),
        );
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"hp\": {:.3},\n  \"max_hp\": {:.3},\n  \"ap\": {:.3},\n  \"max_ap\": {:.3},\n  \"level\": {},\n  \"xp\": {},\n  \"xp_next\": {},\n  \"caps\": {},\n",
                self.hp,
                self.max_hp,
                self.ap,
                self.max_ap,
                self.level,
                self.xp,
                self.xp_next,
                self.caps,
            ),
        );
        out.push_str("  \"special\": [");
        for (i, &v) in self.special.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        out.push_str("],\n  \"tag_skills\": [");
        for (i, &b) in self.tag_skills.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(if b { "true" } else { "false" });
        }
        out.push_str("],\n  \"skill_points_spent\": [");
        for (i, &v) in self.skill_points_spent.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        out.push_str("],\n  \"perks\": [");
        for (i, &v) in self.perks.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "],\n  \"pending_skill_points\": {},\n  \"pending_perks\": {},\n  \"char_created\": {},\n",
                self.pending_skill_points, self.pending_perks, self.char_created,
            ),
        );
        write_u32_list(&mut out, "passed_skill_checks", &self.passed_skill_checks);
        out.push_str(",\n");

        out.push_str("  \"equipped_weapon\": ");
        match self.equipped_weapon {
            Some(id) => out.push_str(&id.to_string()),
            None => out.push_str("null"),
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                ",\n  \"weapon_holstered\": {},\n  \"guided_stage\": {},\n  \"starter_kit_announced\": {},\n  \"special_tuned_at_clinic\": {}",
                self.weapon_holstered,
                self.guided_stage,
                self.starter_kit_announced,
                self.special_tuned_at_clinic,
            ),
        );
        out.push_str(",\n  \"equipped_armor\": ");
        match self.equipped_armor {
            Some(id) => out.push_str(&id.to_string()),
            None => out.push_str("null"),
        }
        out.push_str(",\n");

        write_pair_list(&mut out, "inventory", &self.inventory);
        out.push_str(",\n");
        write_pair_list(&mut out, "ammo_in_clip", &self.ammo_in_clip);
        out.push_str(",\n");
        write_u32_list(&mut out, "picked_up_refs", &self.picked_up_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "dead_actors", &self.dead_actors);
        out.push_str(",\n");
        write_u32_list(&mut out, "talked_to_npcs", &self.talked_to_npcs);
        out.push_str(",\n");
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!("  \"geckos_killed\": {},\n", self.geckos_killed),
        );
        write_nested_pair_list(&mut out, "container_contents", &self.container_contents);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "actor_loot", &self.actor_loot);
        out.push_str(",\n");

        out.push_str("  \"quests\": [");
        for (i, (qid, edid, title, stage, completed, objective)) in self.quests.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    [{}, {}, {}, {}, {}, {}]",
                    qid,
                    json_str(edid),
                    json_str(title),
                    stage,
                    completed,
                    json_str(objective),
                ),
            );
        }
        if !self.quests.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("],\n");

        write_u32_list(&mut out, "unlocked_refs", &self.unlocked_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "disabled_refs", &self.disabled_refs);
        out.push_str(",\n  \"globals\": [");
        for (i, &(k, v)) in self.globals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v:.4}]"));
        }
        out.push_str("],\n  \"script_locals\": [");
        for (i, &(o, idx, v)) in self.script_locals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{o}, {idx}, {v:.4}]"));
        }
        out.push_str("]\n}\n");
        out
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let mut p = JsonParser::new(text);
        let root = p.parse_value()?;
        let JsonVal::Object(map) = root else {
            return Err("save root must be a JSON object".into());
        };

        let get_str = |k: &str, default: &str| -> String {
            match map.get(k) {
                Some(JsonVal::Str(s)) => s.clone(),
                _ => default.to_string(),
            }
        };
        let get_f32 = |k: &str, default: f32| -> f32 {
            match map.get(k) {
                Some(JsonVal::Num(n)) => *n as f32,
                _ => default,
            }
        };
        let get_u32 = |k: &str, default: u32| -> u32 {
            match map.get(k) {
                Some(JsonVal::Num(n)) if *n >= 0.0 => *n as u32,
                _ => default,
            }
        };
        let get_bool = |k: &str, default: bool| -> bool {
            match map.get(k) {
                Some(JsonVal::Bool(b)) => *b,
                _ => default,
            }
        };
        let get_opt_u32 = |k: &str| -> Option<u32> {
            match map.get(k) {
                Some(JsonVal::Num(n)) if *n >= 0.0 => Some(*n as u32),
                _ => None,
            }
        };

        let pos = match map.get("pos") {
            Some(JsonVal::Array(a)) if a.len() >= 3 => [
                a[0].as_f64().unwrap_or(0.0) as f32,
                a[1].as_f64().unwrap_or(0.0) as f32,
                a[2].as_f64().unwrap_or(0.0) as f32,
            ],
            _ => [0.0, 0.0, 0.0],
        };

        let mut special = [5u8; 7];
        if let Some(JsonVal::Array(a)) = map.get("special") {
            for (i, slot) in special.iter_mut().enumerate() {
                if let Some(v) = a.get(i).and_then(JsonVal::as_f64) {
                    *slot = v.clamp(1.0, 10.0) as u8;
                }
            }
        }

        let mut tag_skills = [false; 13];
        if let Some(JsonVal::Array(a)) = map.get("tag_skills") {
            for (i, slot) in tag_skills.iter_mut().enumerate() {
                if let Some(b) = a.get(i).and_then(JsonVal::as_bool) {
                    *slot = b;
                }
            }
        } else {
            // Backward-compatible defaults for older saves without tag_skills
            tag_skills[3] = true; // Guns
            tag_skills[5] = true; // Medicine
            tag_skills[10] = true; // Speech
        }

        let mut skill_points_spent = [0u8; 13];
        if let Some(JsonVal::Array(a)) = map.get("skill_points_spent") {
            for (i, slot) in skill_points_spent.iter_mut().enumerate() {
                if let Some(v) = a.get(i).and_then(JsonVal::as_f64) {
                    *slot = v.clamp(0.0, 100.0) as u8;
                }
            }
        }

        let mut perks = Vec::new();
        if let Some(JsonVal::Array(a)) = map.get("perks") {
            for item in a {
                if let Some(v) = item.as_f64() {
                    perks.push(v.clamp(0.0, 255.0) as u8);
                }
            }
        }

        let parse_pairs = |k: &str| -> Vec<(u32, u32)> {
            let mut out = Vec::new();
            if let Some(JsonVal::Array(arr)) = map.get(k) {
                for item in arr {
                    if let JsonVal::Array(pair) = item {
                        if pair.len() >= 2 {
                            if let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) {
                                out.push((a as u32, b as u32));
                            }
                        }
                    }
                }
            }
            out
        };

        let parse_u32s = |k: &str| -> Vec<u32> {
            let mut out = Vec::new();
            if let Some(JsonVal::Array(arr)) = map.get(k) {
                for item in arr {
                    if let Some(v) = item.as_f64() {
                        out.push(v as u32);
                    }
                }
            }
            out
        };

        let parse_nested_pairs = |k: &str| -> Vec<(u32, Vec<(u32, u32)>)> {
            let mut out = Vec::new();
            if let Some(JsonVal::Array(arr)) = map.get(k) {
                for entry in arr {
                    if let JsonVal::Array(pair) = entry {
                        if pair.len() >= 2 {
                            if let (Some(id), JsonVal::Array(items)) =
                                (pair[0].as_f64(), &pair[1])
                            {
                                let mut sub = Vec::new();
                                for it in items {
                                    if let JsonVal::Array(p2) = it {
                                        if p2.len() >= 2 {
                                            if let (Some(a), Some(b)) =
                                                (p2[0].as_f64(), p2[1].as_f64())
                                            {
                                                sub.push((a as u32, b as u32));
                                            }
                                        }
                                    }
                                }
                                out.push((id as u32, sub));
                            }
                        }
                    }
                }
            }
            out
        };

        let mut quests = Vec::new();
        if let Some(JsonVal::Array(arr)) = map.get("quests") {
            for entry in arr {
                if let JsonVal::Array(q) = entry {
                    if q.len() >= 6 {
                        let qid = q[0].as_f64().unwrap_or(0.0) as u32;
                        let edid = q[1].as_str().unwrap_or("").to_string();
                        let title = q[2].as_str().unwrap_or("").to_string();
                        let stage = q[3].as_f64().unwrap_or(0.0) as i16;
                        let completed = q[4].as_bool().unwrap_or(false);
                        let objective = q[5].as_str().unwrap_or("").to_string();
                        quests.push((qid, edid, title, stage, completed, objective));
                    }
                }
            }
        }

        let mut globals = Vec::new();
        if let Some(JsonVal::Array(arr)) = map.get("globals") {
            for entry in arr {
                if let JsonVal::Array(p) = entry {
                    if p.len() >= 2 {
                        if let (Some(k), Some(v)) = (p[0].as_f64(), p[1].as_f64()) {
                            globals.push((k as u32, v as f32));
                        }
                    }
                }
            }
        }
        let mut script_locals = Vec::new();
        if let Some(JsonVal::Array(arr)) = map.get("script_locals") {
            for entry in arr {
                if let JsonVal::Array(t) = entry {
                    if t.len() >= 3 {
                        if let (Some(o), Some(idx), Some(v)) =
                            (t[0].as_f64(), t[1].as_f64(), t[2].as_f64())
                        {
                            script_locals.push((o as u32, idx as u16, v as f32));
                        }
                    }
                }
            }
        }

        Ok(Self {
            version: get_u32("version", SAVE_FORMAT_VERSION),
            cell_spec: get_str("cell_spec", "Goodsprings"),
            world_edid: get_str("world_edid", "WastelandNV"),
            pos,
            yaw_deg: get_f32("yaw_deg", 0.0),
            pitch_deg: get_f32("pitch_deg", 0.0),
            walk_mode: get_bool("walk_mode", true),
            hour: get_f32("hour", 15.5),
            hp: get_f32("hp", 120.0),
            max_hp: get_f32("max_hp", 120.0),
            ap: get_f32("ap", 85.0),
            max_ap: get_f32("max_ap", 85.0),
            level: get_u32("level", 1),
            xp: get_u32("xp", 0),
            xp_next: get_u32("xp_next", 200),
            caps: get_u32("caps", 50),
            special,
            tag_skills,
            skill_points_spent,
            perks,
            pending_skill_points: get_u32("pending_skill_points", 0),
            pending_perks: get_u32("pending_perks", 0),
            char_created: get_bool("char_created", false),
            passed_skill_checks: parse_u32s("passed_skill_checks"),
            inventory: parse_pairs("inventory"),
            equipped_weapon: get_opt_u32("equipped_weapon"),
            weapon_holstered: get_bool("weapon_holstered", false),
            equipped_armor: get_opt_u32("equipped_armor"),
            ammo_in_clip: parse_pairs("ammo_in_clip"),
            picked_up_refs: parse_u32s("picked_up_refs"),
            container_contents: parse_nested_pairs("container_contents"),
            dead_actors: parse_u32s("dead_actors"),
            actor_loot: parse_nested_pairs("actor_loot"),
            talked_to_npcs: parse_u32s("talked_to_npcs"),
            geckos_killed: get_u32("geckos_killed", 0),
            guided_stage: get_u32("guided_stage", GUIDED_STAGE_TALK_DOC as u32) as u16,
            starter_kit_announced: get_bool("starter_kit_announced", false),
            special_tuned_at_clinic: get_bool("special_tuned_at_clinic", false),
            quests,
            globals,
            unlocked_refs: parse_u32s("unlocked_refs"),
            disabled_refs: parse_u32s("disabled_refs"),
            script_locals,
        })
    }

    pub fn write_to_file<P: AsRef<Path>>(&self, path: P) -> Result<(), String> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create save dir {}: {e}", parent.display()))?;
            }
        }
        let json = self.to_json();
        fs::write(p, json).map_err(|e| format!("failed to write save {}: {e}", p.display()))
    }

    pub fn read_from_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let p = path.as_ref();
        let text = fs::read_to_string(p)
            .map_err(|e| format!("failed to read save {}: {e}", p.display()))?;
        Self::from_json(&text)
    }
}

/// Resolve the default save file path (`--save` > `$GIZLET_SAVE_DIR/save0.json` > `./openbryo_save.json`).
pub fn resolve_save_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(dir) = std::env::var("GIZLET_SAVE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("save0.json");
        }
    }
    PathBuf::from("openbryo_save.json")
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_u32_list(out: &mut String, key: &str, vals: &[u32]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, &v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&v.to_string());
    }
    out.push(']');
}

fn write_pair_list(out: &mut String, key: &str, vals: &[(u32, u32)]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, &(a, b)) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = std::fmt::Write::write_fmt(out, format_args!("[{a}, {b}]"));
    }
    out.push(']');
}

fn write_nested_pair_list(out: &mut String, key: &str, vals: &[(u32, Vec<(u32, u32)>)]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, (id, items)) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = std::fmt::Write::write_fmt(out, format_args!("[{id}, ["));
        for (j, &(a, b)) in items.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(out, format_args!("[{a}, {b}]"));
        }
        out.push_str("]]");
    }
    out.push(']');
}

#[derive(Debug)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(HashMap<String, JsonVal>),
}

impl JsonVal {
    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(JsonVal::Str(self.parse_string()?)),
            Some(b't') => self.expect_literal(b"true").map(|_| JsonVal::Bool(true)),
            Some(b'f') => self.expect_literal(b"false").map(|_| JsonVal::Bool(false)),
            Some(b'n') => self.expect_literal(b"null").map(|_| JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            other => Err(format!(
                "unexpected JSON token {:?} at byte {}",
                other.map(|c| c as char),
                self.pos
            )),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), String> {
        self.skip_ws();
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("expected literal at byte {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err("truncated JSON string escape".into());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' if self.pos + 4 <= self.bytes.len() => {
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .unwrap_or("003f");
                            self.pos += 4;
                            if let Ok(code) = u32::from_str_radix(hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    // Decode UTF-8 cleanly
                    let start = self.pos - 1;
                    let s = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    let ch = s.chars().next().unwrap();
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number UTF-8".to_string())?;
        let n = s
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number '{s}'"))?;
        Ok(JsonVal::Num(n))
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(map));
        }
        loop {
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_data_json_roundtrip_preserves_exact_rpg_state() {
        let mut rpg = RpgState::default();
        rpg.hp = 92.5;
        rpg.caps = 137;
        rpg.level = 2;
        rpg.xp = 75;
        rpg.equipped_weapon = Some(0x000e_3778);
        rpg.weapon_holstered = true;
        rpg.guided_stage = 30;
        rpg.starter_kit_announced = true;
        rpg.equipped_armor = Some(0x0002_0423);
        rpg.inventory.push(InventoryItem {
            form_id: 0x000e_3778,
            count: 1,
        });
        rpg.inventory.push(InventoryItem {
            form_id: 0x0001_5169,
            count: 4,
        });
        rpg.ammo_in_clip.insert(0x000e_3778, 11);
        rpg.picked_up_refs.insert(0x0010_5bf3);
        rpg.dead_actors.insert(0x0015_9617);
        rpg.container_contents.insert(
            0x0010_3e37,
            vec![InventoryItem {
                form_id: 0x0001_5169,
                count: 2,
            }],
        );
        rpg.quests.push(QuestProgress {
            quest_id: 0x0010_4c1c,
            edid: "VCG01".into(),
            title: "Ain't That a Kick in the Head".into(),
            stage: 50,
            completed: false,
            objective: "Exit Doc \"Mitchell's\" House.".into(),
        });
        rpg.globals.insert(0x0017_6537, 1.0);
        rpg.unlocked_refs.insert(0x0010_873f);
        rpg.disabled_refs.insert(0x0011_8354);
        rpg.script_locals.insert((0x0010_4eae, 4), 1.0);
        rpg.tag_skills[crate::rpg::Skill::Explosives.index()] = true;
        rpg.skill_points_spent[crate::rpg::Skill::Speech.index()] = 12;
        rpg.perks.push(Perk::Toughness);
        rpg.pending_skill_points = 5;
        rpg.pending_perks = 1;
        rpg.char_created = true;
        rpg.passed_skill_checks.insert(0x0010_4c4b);

        let saved = SaveData::from_runtime(
            "GSDocMitchellHouse",
            "WastelandNV",
            [1234.5, -567.25, 7360.0],
            142.5,
            -6.0,
            true,
            14.25,
            &rpg,
        );
        let json = saved.to_json();
        let loaded = SaveData::from_json(&json).expect("valid JSON");

        assert_eq!(loaded.cell_spec, "GSDocMitchellHouse");
        assert_eq!(loaded.caps, 137);
        assert_eq!(loaded.level, 2);
        assert_eq!(loaded.xp, 75);
        assert_eq!(loaded.equipped_weapon, Some(0x000e_3778));
        assert!(loaded.weapon_holstered);
        assert_eq!(loaded.guided_stage, 30);
        assert!(loaded.starter_kit_announced);
        assert_eq!(loaded.equipped_armor, Some(0x0002_0423));
        assert_eq!(loaded.ammo_in_clip, vec![(0x000e_3778, 11)]);
        assert_eq!(loaded.picked_up_refs, vec![0x0010_5bf3]);
        assert_eq!(loaded.dead_actors, vec![0x0015_9617]);
        assert_eq!(loaded.container_contents.len(), 1);
        assert_eq!(loaded.quests.len(), 1);
        assert_eq!(loaded.quests[0].5, "Exit Doc \"Mitchell's\" House.");
        assert_eq!(loaded.globals, vec![(0x0017_6537, 1.0)]);
        assert_eq!(loaded.unlocked_refs, vec![0x0010_873f]);
        assert_eq!(loaded.disabled_refs, vec![0x0011_8354]);
        assert_eq!(loaded.script_locals, vec![(0x0010_4eae, 4, 1.0)]);
        assert!(loaded.tag_skills[crate::rpg::Skill::Explosives.index()]);
        assert_eq!(loaded.skill_points_spent[crate::rpg::Skill::Speech.index()], 12);
        assert_eq!(loaded.perks, vec![Perk::Toughness.id()]);
        assert_eq!(loaded.pending_skill_points, 5);
        assert_eq!(loaded.pending_perks, 1);
        assert!(loaded.char_created);
        assert_eq!(loaded.passed_skill_checks, vec![0x0010_4c4b]);
        assert!((loaded.pos[0] - 1234.5).abs() < 1e-2);
        assert!((loaded.hp - 92.5).abs() < 1e-2);
    }
}
