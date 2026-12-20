use super::{InputFrame, View};
use openbryo_gfx::sdl::*;

/// Cycle the regular quick-equipped slots until a usable ranged weapon is in
/// hand. In this control scheme X *release* reloads, a long hold holsters.
#[derive(Default)]
pub(super) struct Combat {
    cycling: usize,
    stimpak_wait: f32,
    shot_wait: f32,
}

impl Combat {
    pub(super) fn engage(
        &mut self,
        v: &View<'_>,
        mut pad: InputFrame,
        dt: f32,
    ) -> Result<InputFrame, String> {
        let r = v.rpg;
        self.stimpak_wait -= dt;
        self.shot_wait -= dt;
        if r.hp < r.max_hp * 0.6
            && self.stimpak_wait <= 0.0
            && r.inventory
                .iter()
                .any(|it| it.count > 0 && openbryo_world::rpg::is_engine_stimpak(v.esm, it.form_id))
        {
            self.stimpak_wait = 0.5;
            return Ok(InputFrame::press(CONTROLLER_BUTTON_DPAD_UP));
        }
        let status = r.equipped_weapon_ammo_status(v.esm);
        let firearm = r
            .equipped_weapon
            .and_then(|id| v.esm.weapons.get(&id))
            .filter(|w| !w.is_explosive() && !w.is_melee());
        if firearm.is_none()
            || status
                .as_ref()
                .is_none_or(|(_, clip, spare, _)| *clip == 0 && *spare == 0)
        {
            self.cycling += 1;
            if self.cycling > r.inventory.len() + 1 {
                return Err("Out of ranged weapons or ammunition".into());
            }
            return Ok(InputFrame::press(CONTROLLER_BUTTON_DPAD_RIGHT));
        }
        self.cycling = 0;
        if r.weapon_holstered || status.as_ref().is_some_and(|(_, clip, _, _)| *clip == 0) {
            return Ok(InputFrame::press(CONTROLLER_BUTTON_X));
        }
        if pad.rt > 0.35 {
            if self.shot_wait > 0.0 {
                pad.rt = 0.0;
            } else {
                self.shot_wait = firearm
                    .map_or(0.5, |w| w.fire_cooldown_secs())
                    .max(dt * 2.0);
                println!("[pad] RT ammo={status:?}");
            }
        }
        Ok(pad)
    }
}
