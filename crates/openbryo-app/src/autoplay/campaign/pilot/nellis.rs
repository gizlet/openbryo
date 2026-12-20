//! The embassy marker points to Pearl, behind a locked gate. Follow the
//! normal entrance and its conversations before asking her for support.
use super::{active, dist, target, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;

const SHACK: u32 = 0x0015_78f1;
const ENTRANCE: u32 = 0x000f_f57a;
const GUARD: u32 = 0x000f_f57c;
const RAQUEL: u32 = 0x000f_f269;
const PEARL: u32 = 0x000f_f26b;
const DOCTOR: u32 = 0x000f_f267;

#[derive(Default)]
pub(super) struct Nellis {
    passed_shack: bool,
    last: Option<(u16, i32, u32)>,
}

impl Nellis {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        mission: &QuestRecord,
    ) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        if mission.edid != "VMS23" || !active(v, mission.form_id, 10) {
            return Ok(None);
        }
        let story = v
            .esm
            .find_quest_by_edid("VMS15")
            .ok_or("Missing Volare quest")?;
        let stage = v.rpg.quest_stage(story.form_id);
        let objective = [55, 50, 45, 40, 35, 30, 25]
            .into_iter()
            .find(|&i| active(v, story.form_id, i))
            .unwrap_or(0);
        let fame = v
            .esm
            .find_reputation_by_edid("RepNVBoomer")
            .and_then(|rep| v.rpg.reputations.get(&rep.form_id))
            .map_or(0, |&(fame, _)| fame as u32);
        if self.last != Some((stage, objective, fame)) {
            self.last = Some((stage, objective, fame));
            println!(
                "[route] VMS15 stage={stage} objective={objective} fame={fame} equipment={:?}",
                v.rpg.equipped_weapon_ammo_status(v.esm)
            );
        }
        let approach = |rid| target(v, rid, false, false).map(|(g, _)| (rid, g));
        if stage < 20 {
            if w.scene.is_interior || w.world_edid != "WastelandNV" {
                return Ok(None);
            }
            if v.rpg.is_ref_enabled(v.esm, ENTRANCE) {
                if !self.passed_shack {
                    let marker = v
                        .esm
                        .find_map_marker_by_id(SHACK)
                        .ok_or("Missing Fields' Shack marker")?;
                    let p = Vec3::from_array(marker.pos);
                    if dist(w.player.foot_pos, p) >= 1200. {
                        return Ok(Some((SHACK, Goal::Reach(p))));
                    }
                    self.passed_shack = true;
                }
                let gate = v
                    .esm
                    .persistent_positions
                    .get(&ENTRANCE)
                    .ok_or("Missing Boomer entrance trigger")?;
                return Ok(Some((ENTRANCE, Goal::Reach(Vec3::from_array(*gate)))));
            }
            // The trigger enables the guard. His greeting enables Raquel,
            // whose offered introduction starts the game's escort to Pearl.
            let q = v
                .esm
                .find_quest_by_edid("VFreeformNellis")
                .ok_or("Missing base dialogue")?;
            let intro = super::super::variable(v.esm, q.form_id, "iNellisFrontGateStart")?;
            if v.rpg.script_locals.get(&intro).copied().unwrap_or_default() == 0. {
                return Ok(approach(RAQUEL).or_else(|| approach(GUARD)));
            }
            return Ok(None);
        }
        let rid = match objective {
            25 => DOCTOR,
            30 | 55 => PEARL,
            35 | 50 => 0x000f_f26a, // Loyal
            _ => return Ok(None),
        };
        Ok(approach(rid))
    }
}

pub(super) fn dialogue_priority(topic: &str) -> u8 {
    match topic {
        "VFreeformNellisNellisRaquelTopic000"
        | "VMS15NellisPearlTopic000"
        | "VFreeformNellisNellisPearlTopic010"
        | "VFreeformNellisNellisPearlTopic016" => 14,
        "VFreeformNellisNellisArgyllTopic001" | "VFreeformNellisNellisArgyllTopic003" => 12,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert!(esm.find_map_marker_by_id(SHACK).is_some());
    assert!(esm.persistent_positions.contains_key(&ENTRANCE));
    for actor in [GUARD, RAQUEL, PEARL, DOCTOR] {
        assert!(esm.persistent_actors.contains_key(&actor));
    }
    let quest = esm.find_quest_by_edid("VMS15").unwrap();
    assert!(quest
        .objectives
        .iter()
        .any(|o| o.index == 25 && o.target_refs.contains(&DOCTOR)));
    let db = esm.dialogue();
    for id in [0x1048b4, 0xff779, 0x1050fd, 0x14392c, 0x1050ea] {
        let info = db.infos.iter().find(|i| i.form_id == id).unwrap();
        let topic = &db.topics[&info.dial_id];
        assert!(
            dialogue_priority(&topic.edid) > 0,
            "Missing dialogue priority for {}",
            topic.edid
        );
    }
}
