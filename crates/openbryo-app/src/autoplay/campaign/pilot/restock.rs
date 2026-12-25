//! Pre-battle medical restock at already-discovered wasteland doctors before
//! returning to the Strip for Hoover Dam. Uses only fast-travel, walking,
//! ordinary unowned First Aid Kits, and standard merchant bartering.
use super::{active, dist, target, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;

pub(super) const NOVAC_MARKER: u32 = 0x0009_289b;
pub(super) const GOODSPRINGS_MARKER: u32 = 0x000c_df51;
pub(super) const ADA_STRAUS: u32 = 0x000c_e94e;
pub(super) const ADA_STRAUS_BASE: u32 = 0x000c_e88c;
pub(super) const DOC_MITCHELL: u32 = 0x0010_4c0f;
pub(super) const DOC_MITCHELL_BASE: u32 = 0x0010_4c0c;
const DOC_HOUSE: u32 = 0x0010_3df9;
const DOC_HOUSE_EXIT: u32 = 0x0010_3e61;
const DOC_HOUSE_KITS: &[u32] = &[0x0010_62c5, 0x0010_62c6];

const TARGET_STIMPAKS: u32 = 24;

#[derive(Default)]
pub(super) struct Restock {
    visited_ada: bool,
    visited_mitchell: bool,
    done: bool,
}

fn stimpak_count(v: &View<'_>) -> u32 {
    v.rpg
        .inventory
        .iter()
        .filter(|i| openbryo_world::rpg::is_engine_stimpak(v.esm, i.form_id))
        .map(|i| i.count)
        .sum()
}

fn pre_battle_return(v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
    matches!(
        (q.edid.as_str(), idx),
        ("VMQHouse7", 78) | ("VMQYesMan03", 90)
    ) && active(v, q.form_id, idx)
}

impl Restock {
    pub(super) fn bartering(&self, speaker_ref_id: u32) -> bool {
        !self.done
            && ((speaker_ref_id == ADA_STRAUS && !self.visited_ada)
                || (speaker_ref_id == DOC_MITCHELL && !self.visited_mitchell))
    }

    pub(super) fn is_doctor_base(&self, base_id: u32) -> bool {
        !self.done && matches!(base_id, ADA_STRAUS_BASE | DOC_MITCHELL_BASE)
    }

    pub(super) fn finish_speaker(&mut self, speaker_ref_id: u32) {
        if speaker_ref_id == ADA_STRAUS {
            self.visited_ada = true;
        } else if speaker_ref_id == DOC_MITCHELL {
            self.visited_mitchell = true;
        }
    }

    pub(super) fn finish_base(&mut self, base_id: u32) {
        if base_id == ADA_STRAUS_BASE {
            self.visited_ada = true;
        } else if base_id == DOC_MITCHELL_BASE {
            self.visited_mitchell = true;
        }
    }

    pub(super) fn is_active(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
        if self.done || !pre_battle_return(v, q, idx) {
            return false;
        }
        v.world.is_some_and(|w| {
            w.scene.cell_form_id == Some(DOC_HOUSE)
                || (!w.scene.is_interior
                    && w.world_edid == "WastelandNV"
                    && stimpak_count(v) < TARGET_STIMPAKS
                    && (!self.visited_ada || !self.visited_mitchell))
        })
    }

    pub(super) fn travelling(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
        if self.done || !pre_battle_return(v, q, idx) {
            return false;
        }
        v.world.is_some_and(|w| {
            !w.scene.is_interior
                && w.world_edid == "WastelandNV"
                && (!self.visited_ada || !self.visited_mitchell)
                && stimpak_count(v) < TARGET_STIMPAKS
        })
    }

    pub(super) fn fast_travel_marker(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> Option<u32> {
        if self.done || !pre_battle_return(v, q, idx) {
            return None;
        }
        let w = v.world?;
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return None;
        }
        if stimpak_count(v) >= TARGET_STIMPAKS {
            return None;
        }
        let marker = if !self.visited_ada {
            NOVAC_MARKER
        } else if !self.visited_mitchell {
            GOODSPRINGS_MARKER
        } else {
            return None;
        };
        let pos = v
            .esm
            .find_map_marker_by_id(marker)
            .map(|m| Vec3::from_array(m.pos))?;
        (dist(w.player.foot_pos, pos) > 4500.0).then_some(marker)
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        idx: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        if self.done || !pre_battle_return(v, q, idx) {
            return Ok(None);
        }
        let Some(w) = v.world else { return Ok(None) };
        let in_doc_house = w.scene.cell_form_id == Some(DOC_HOUSE);
        if w.scene.is_interior && !in_doc_house {
            return Ok(None);
        }
        if !w.scene.is_interior && w.world_edid != "WastelandNV" {
            return Ok(None);
        }
        let stims = stimpak_count(v);
        if !self.visited_ada && !in_doc_house && stims < TARGET_STIMPAKS {
            if let Some((g, _)) = target(v, ADA_STRAUS, false, false) {
                return Ok(Some((ADA_STRAUS, g)));
            }
            self.visited_ada = true;
        }
        if !self.visited_mitchell && stims < TARGET_STIMPAKS {
            if in_doc_house {
                if let Some(&kit) = DOC_HOUSE_KITS.iter().find(|&&kit| {
                    w.scene
                        .containers
                        .iter()
                        .any(|c| c.form_id == kit && c.lock.is_none())
                        && !v
                            .rpg
                            .container_contents
                            .get(&kit)
                            .is_some_and(Vec::is_empty)
                }) {
                    if let Some((g, _)) = target(v, kit, false, false) {
                        return Ok(Some((kit, g)));
                    }
                }
            }
            if let Some((g, _)) = target(v, DOC_MITCHELL, false, false) {
                return Ok(Some((DOC_MITCHELL, g)));
            }
            self.visited_mitchell = true;
        }
        if in_doc_house {
            if let Some((g, _)) = target(v, DOC_HOUSE_EXIT, false, false) {
                return Ok(Some((DOC_HOUSE_EXIT, g)));
            }
        }
        self.done = true;
        println!(
            "[route] pre-battle restock complete stimpaks={} caps={}",
            stims, v.rpg.caps
        );
        Ok(None)
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert!(esm.find_map_marker_by_id(NOVAC_MARKER).is_some());
    assert!(esm.find_map_marker_by_id(GOODSPRINGS_MARKER).is_some());
    assert!(esm.merchant_containers.contains_key(&ADA_STRAUS));
    assert!(esm.merchant_containers.contains_key(&DOC_MITCHELL));
    assert_eq!(esm.persistent_actors[&ADA_STRAUS].base_id, ADA_STRAUS_BASE);
    assert_eq!(
        esm.persistent_actors[&DOC_MITCHELL].base_id,
        DOC_MITCHELL_BASE
    );
}
