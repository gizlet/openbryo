//! Both town paths use the QSTA refs from the supplied records. Pete's INFO
//! equips four settlers. A subsequent Sunny INFO awards the player dynamite.
use super::{active, variable, AppOverlay, EsmIndex, InputFrame, Route, View};
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
use std::collections::BTreeMap;

const RECRUITS: [(i32, &str); 5] = [
    (10, "bSunnyHelp"),
    (20, "bTrudyHelp"),
    (30, "bChetHelp"),
    (40, "bPeteHelp"),
    (45, ""),
];

pub(super) struct Town {
    route: Route,
    quest: u32,
    opposing: u32,
    settlers: Vec<u32>,
    dynamite: u32,
    stimpak: u32,
    previous: Option<Inventory>,
    pub(super) recruits: BTreeMap<i32, u64>,
    pub(super) award_frame: Option<u64>,
    pub(super) raid_frame: Option<u64>,
    assisted: bool,
}

#[derive(Default, Clone, Copy)]
struct Inventory {
    speaker: Option<u32>,
    offered: [bool; RECRUITS.len()],
    settlers: [u32; 4],
    dynamite: u32,
    stimpak: u32,
}

impl Inventory {
    fn pete_equipped_everyone(&self, after: &Self) -> bool {
        self.settlers
            .iter()
            .zip(after.settlers)
            .all(|(&before, count)| count.checked_sub(before) == Some(1))
    }
}

impl Town {
    pub(super) fn load(esm: &EsmIndex, route: Route, quest: u32) -> Result<Self, String> {
        let other = if route == Route::Goodsprings {
            "VMS16b"
        } else {
            "VMS16"
        };
        let opposing = esm
            .find_quest_by_edid(other)
            .ok_or("Missing opposing Goodsprings branch")?
            .form_id;
        let mut settlers = Vec::new();
        if route == Route::Goodsprings {
            for i in 1..=4 {
                let name = format!("GoodspringsSettler{i:02}Ref");
                settlers.push(
                    esm.persistent_actors
                        .values()
                        .find(|a| a.edid.eq_ignore_ascii_case(&name))
                        .ok_or_else(|| format!("Missing {name}"))?
                        .ref_id,
                );
            }
            for (objective, flag) in RECRUITS {
                if !flag.is_empty() {
                    variable(esm, quest, flag)?;
                }
                if !esm.quests[&quest]
                    .objectives
                    .iter()
                    .any(|o| o.index == objective && !o.target_refs.is_empty())
                {
                    return Err(format!(
                        "Missing VMS16 QSTA for recruitment objective {objective}"
                    ));
                }
            }
        }
        Ok(Self {
            route,
            quest,
            opposing,
            settlers,
            dynamite: esm
                .find_weapon_by_edid("WeapNVDynamite")
                .ok_or("Missing dynamite")?
                .form_id,
            stimpak: esm
                .find_alch_by_edid("Stimpak")
                .ok_or("Missing Stimpak")?
                .form_id,
            previous: None,
            recruits: BTreeMap::new(),
            award_frame: None,
            raid_frame: None,
            assisted: false,
        })
    }

    fn inventory(&self, view: &View<'_>) -> Inventory {
        let mut state = Inventory {
            speaker: match view.overlay {
                AppOverlay::Dialogue(s) => Some(s.speaker_ref_id),
                _ => None,
            },
            offered: RECRUITS.map(|(index, _)| active(view, self.quest, index)),
            dynamite: view.rpg.item_count(self.dynamite),
            stimpak: view.rpg.item_count(self.stimpak),
            ..Default::default()
        };
        for (count, id) in state.settlers.iter_mut().zip(&self.settlers) {
            *count = view
                .rpg
                .actor_loot
                .get(id)
                .and_then(|items| items.iter().find(|i| i.form_id == self.dynamite))
                .map_or(0, |i| i.count);
        }
        state
    }

    pub(super) fn observe(
        &mut self,
        view: &View<'_>,
        pad: InputFrame,
        frame: u64,
        completed: bool,
    ) -> Result<(), String> {
        let r = view.rpg;
        if r.quests
            .iter()
            .any(|q| q.quest_id == self.opposing && q.completed)
        {
            return Err("Opposing Goodsprings branch completed".into());
        }
        let q = &view.esm.quests[&self.quest];
        let targets = |index| {
            q.objectives
                .iter()
                .find(|o| o.index == index)
                .map(|o| o.target_refs.as_slice())
                .unwrap_or_default()
        };
        let done = |index| r.completed_objectives.contains(&(self.quest, index));
        let dead = |id: &u32| r.dead_actors.contains(id) || r.dead_ref_bases.contains_key(id);
        if !completed && active(view, self.quest, 70) {
            self.raid_frame.get_or_insert(frame);
            self.assisted |= pad.rt > 0.35;
        }
        if self.route == Route::Goodsprings {
            let now = self.inventory(view);
            let before = self.previous.replace(now).unwrap_or_default();
            let accepted = |index| {
                pad.held(CONTROLLER_BUTTON_A)
                    && before
                        .speaker
                        .is_some_and(|id| targets(index).contains(&id))
            };
            for (slot, (index, _)) in RECRUITS.into_iter().enumerate() {
                if self.recruits.contains_key(&index) || !done(index) {
                    continue;
                }
                if !before.offered[slot] {
                    return Err(format!(
                        "VMS16 objective {index} completed before it was offered"
                    ));
                }
                if !accepted(index) {
                    return Err(format!("VMS16 objective {index} completed without its QSTA speaker and controller accept"));
                }
                if index == 40 && !before.pete_equipped_everyone(&now) {
                    return Err(format!(
                        "Pete did not equip all settlers: {:?} -> {:?}",
                        before.settlers, now.settlers
                    ));
                }
                if index == 45 && now.stimpak.checked_sub(before.stimpak) != Some(3) {
                    return Err("Doc did not grant three Stimpaks".into());
                }
                self.recruits.insert(index, frame);
                println!("[route] f={frame} recruited VMS16 QOBJ {index}");
            }
            if self.recruits.contains_key(&40)
                && accepted(10)
                && now.dynamite.checked_sub(before.dynamite) == Some(5)
            {
                self.award_frame = Some(frame);
                println!("[route] f={frame} Sunny awarded five dynamite");
            }
            if self.raid_frame.is_some() {
                for (index, flag) in RECRUITS {
                    if !self.recruits.contains_key(&index)
                        || (!flag.is_empty()
                            && r.script_locals.get(&variable(view.esm, self.quest, flag)?)
                                != Some(&1.0))
                    {
                        return Err(format!(
                            "Raid missing VMS16 recruitment objective {index} {flag}"
                        ));
                    }
                }
                if self.award_frame.is_none() {
                    return Err("No dynamite award from Sunny after Pete".into());
                }
            }
        }
        if completed {
            if self.raid_frame.is_none() || !self.assisted {
                return Err("Town quest ended without active raid and controller combat".into());
            }
            if self.route == Route::Goodsprings {
                if !done(70) || targets(70).len() != 6 || !targets(70).iter().all(dead) {
                    return Err("VMS16 completed without all six attackers defeated".into());
                }
            } else {
                let defenders = &view.esm.quests[&self.opposing].objectives;
                let defeated = [10, 20, 40, 45].iter().all(|index| {
                    defenders
                        .iter()
                        .find(|o| o.index == *index)
                        .is_some_and(|o| o.target_refs.iter().any(dead))
                });
                if !done(10) || !targets(10).iter().any(dead) || !defeated || !done(60) {
                    return Err(
                        "VMS16b completed without Ringo, Cobb's order and the four defenders"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preexisting_dynamite_or_a_partial_grant_cannot_prove_petes_help() {
        let before = Inventory {
            settlers: [0, 2, 3, 4],
            dynamite: 5,
            ..Default::default()
        };
        let after = |settlers| Inventory { settlers, ..before };
        assert!(!before.pete_equipped_everyone(&before));
        assert!(!before.pete_equipped_everyone(&after([1, 3, 4, 4])));
        assert!(before.pete_equipped_everyone(&after([1, 3, 4, 5])));
    }
}
