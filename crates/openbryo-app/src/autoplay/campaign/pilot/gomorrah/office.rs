//! The meeting locker and the casino's checkroom belong to different scripts.
//! Track the original participants through the greeting, chair and aftermath.
use super::{active, InputFrame, View, MAIN, NERO, STORY};
use openbryo_gfx::sdl::{CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B, CONTROLLER_BUTTON_X};
use openbryo_world::script::get_quest_var;

const CACHINO: u32 = 0x11118d;
const SAL: u32 = 0x11267a;
const NERO_ACTOR: u32 = 0x112dc9;
const COUCH: u32 = 0x117dab;
const LOCKER: u32 = 0x11c23e;
const SHOTGUN: u32 = 0x434c;
const SHELLS: u32 = 0x165e79;
const RESPONSE: u32 = 0x11c543;
const CAST: [u32; 3] = [CACHINO, SAL, NERO_ACTOR];

#[derive(PartialEq)]
struct Actor {
    hp: i32,
    hostile: bool,
    target: Option<u32>,
    killer: Option<u32>,
    weapon: Option<u32>,
    package: Option<u32>,
    scripted_hp: Option<i32>,
}

#[derive(Default, PartialEq)]
struct Status {
    dialogue: Option<(u32, u32)>,
    actors: [Option<Actor>; 3],
    door: Option<(bool, bool)>,
    seated: bool,
    locked: bool,
    locker: Option<usize>,
    shotgun: u32,
    shells: u32,
    equipped: Option<u32>,
    allowed: bool,
    chair: i32,
    stage: u16,
}

impl Status {
    fn leave_seat(&self, answered: bool, seat: Option<u32>) -> bool {
        answered && !self.locked && self.seated && self.chair == 3 && seat == Some(COUCH)
    }

    fn supplied(&self) -> bool {
        !self.seated
            && self.allowed
            && self.equipped.is_none()
            && self.shotgun > 0
            && self.shells > 0
            && self.locker == Some(0)
    }
}

#[test]
fn the_meeting_needs_its_own_delivery_and_accepted_reply() {
    let mut s = Status {
        seated: true,
        chair: 3,
        ..Default::default()
    };
    assert!(!s.leave_seat(false, Some(COUCH)));
    assert!(!s.leave_seat(true, None));
    assert!(!s.leave_seat(true, Some(0x117d93)));
    s.locked = true;
    assert!(!s.leave_seat(true, Some(COUCH)));
    s.locked = false;
    assert!(s.leave_seat(true, Some(COUCH)));
    s.seated = false;
    s.shotgun = 1;
    s.shells = 30;
    s.allowed = true;
    assert!(!s.supplied());
    s.locker = Some(0);
    assert!(s.supplied());
    s.shells = 0;
    assert!(!s.supplied());
}

#[derive(Default)]
pub(in super::super) struct Office {
    last: Option<Status>,
    answered: bool,
    opened_items: bool,
    loaded: bool,
    attackers: [bool; 2],
}

impl Office {
    pub(in super::super) fn observe(&mut self, v: &View<'_>, frame: u64) {
        let Some(w) = v.world else { return };
        if w.scene.cell_form_id != Some(MAIN) || (!active(v, STORY, 66) && self.last.is_none()) {
            self.last = None;
            return;
        }
        let dialogue = match v.overlay {
            crate::AppOverlay::Dialogue(d) => d.current_info_id.map(|id| (d.speaker_ref_id, id)),
            _ => None,
        };
        self.answered |= dialogue == Some((SAL, RESPONSE));
        let local = CAST.map(|id| w.runtimes.iter().position(|a| a.form_id == id));
        let actors = local.map(|slot| {
            let i = slot?;
            let a = &w.runtimes[i];
            Some(Actor {
                hp: a.hp.ceil() as i32,
                hostile: a.hostile,
                target: a.combat_target,
                killer: v.rpg.actor_killers.get(&a.form_id).copied(),
                weapon: v
                    .rpg
                    .ref_equipped(a.form_id)
                    .into_iter()
                    .find(|id| v.esm.weapons.contains_key(id)),
                package: w.radiant.actor_snapshot(i).and_then(|p| p.active_pack_id),
                // The VM exposes non-player SetAV overrides separately from live health.
                scripted_hp: v
                    .rpg
                    .script_locals
                    .get(&(a.form_id, 0x8010))
                    .map(|hp| *hp as i32),
            })
        });
        if self.answered && active(v, STORY, 66) {
            // Both bosses can turn on Cachino while the dialogue camera is
            // still restoring. Keep the witnessed participants for this fight.
            for (seen, actor) in self.attackers.iter_mut().zip(&actors[1..]) {
                *seen |= actor.as_ref().is_some_and(|a| {
                    matches!(
                        a.target,
                        Some(openbryo_world::script::PLAYER_REF_ID | CACHINO)
                    )
                });
            }
        }
        let status = Status {
            dialogue,
            actors,
            door: w
                .scene
                .swing_doors
                .iter()
                .find(|d| d.refr_form_id == NERO)
                .map(|d| (v.rpg.effective_lock(NERO, d.lock).is_some(), d.is_open)),
            seated: w.player.is_seated,
            locked: w.director.player_controls.movement_disabled,
            locker: v.rpg.container_contents.get(&LOCKER).map(Vec::len),
            shotgun: v.rpg.item_count(SHOTGUN),
            shells: v.rpg.item_count(SHELLS),
            equipped: v.rpg.equipped_weapon,
            allowed: get_quest_var(v.esm, v.rpg, 0x10c721, "bGunsAllowed") == Some(1.),
            chair: get_quest_var(v.esm, v.rpg, STORY, "iPlayerSitting").unwrap_or_default() as i32,
            stage: v.rpg.quest_stage(STORY),
        };
        if self.last.as_ref() != Some(&status) || frame % 150 == 0 {
            println!("[office] f={frame} stage={} info={dialogue:X?} door(locked,open)={:?} seated={} locked={} chair={} locker={:?} shotgun={} shells={} equipped={:X?} allowed={} hp={:.1} foot={:?}", status.stage, status.door, status.seated, status.locked, status.chair, status.locker, status.shotgun, status.shells, status.equipped, status.allowed, v.rpg.hp, w.player.foot_pos);
            for (i, id) in CAST.into_iter().enumerate() {
                if let (Some(actor), Some(slot)) = (&status.actors[i], local[i]) {
                    let rt = &w.runtimes[slot];
                    println!("[office] f={frame} actor={id:08X} hp={} override={:?} state={:?} hostile={} target={:X?} killer={:X?} weapon={:X?} package={:X?} pos={:?}", actor.hp, actor.scripted_hp, rt.state, actor.hostile, actor.target, actor.killer, actor.weapon, actor.package, rt.pos);
                } else {
                    println!(
                        "[office] f={frame} actor={id:08X} absent cell={:X?}",
                        v.rpg.world_actors.get(id).map(|a| a.cell_id)
                    );
                }
            }
        }
        self.last = Some(status);
    }

    pub(in super::super) fn assailant(&self, v: &View<'_>, actor: u32) -> bool {
        let seen = match actor {
            SAL => self.attackers[0],
            NERO_ACTOR => self.attackers[1],
            _ => false,
        };
        seen && self.answered
            && active(v, STORY, 66)
            && v.rpg.quest_stage(STORY) == 20
            && !v.rpg.failed_quests.contains(&STORY)
            && !v.rpg.stopped_quests.contains(&STORY)
            && v.world.is_some_and(|w| {
                w.scene.cell_form_id == Some(MAIN)
                    && !w.player.is_seated
                    && !w.director.player_controls.fighting_disabled
            })
    }

    pub(in super::super) fn input(
        &mut self,
        v: &View<'_>,
        equip: &mut Option<u32>,
    ) -> Option<InputFrame> {
        let status = self.last.as_ref()?;
        let w = v.world?;
        if w.scene.cell_form_id != Some(MAIN) || !active(v, STORY, 66) || status.locked {
            return None;
        }
        let controls = w.director.player_controls;
        // The normal interact edge is consumed by standing. Never leave the
        // couch while waiting for Sal's actual greeting or the offered answer.
        if !controls.activate_disabled
            && status.leave_seat(self.answered, v.rpg.player_furniture_ref_id)
        {
            return Some(InputFrame::press(CONTROLLER_BUTTON_A));
        }
        if !self.opened_items
            && !controls.pipboy_disabled
            && status.supplied()
            && get_quest_var(v.esm, v.rpg, STORY, "iBossesReady") == Some(3.)
        {
            self.opened_items = true;
            *equip = Some(SHOTGUN);
            return Some(InputFrame::press(CONTROLLER_BUTTON_B));
        }
        if self.opened_items
            && !self.loaded
            && !status.seated
            && !controls.fighting_disabled
            && status.allowed
            && status.equipped == Some(SHOTGUN)
            && v.rpg
                .equipped_weapon_ammo_status(v.esm)
                .is_some_and(|(_, clip, spare, _)| clip == 0 && spare > 0)
        {
            self.loaded = true;
            return Some(InputFrame::press(CONTROLLER_BUTTON_X));
        }
        None
    }
}
