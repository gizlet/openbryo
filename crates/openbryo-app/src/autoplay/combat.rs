use super::{InputFrame, View};
use openbryo_gfx::sdl::*;
use openbryo_world::combat::{is_scripted_device, is_thrown, rounds_per_attack, PlayerAttack};
use openbryo_world::rpg::StealthMovementKind;

/// Prefer ranged weapons, then close with a live attacker if ammunition runs out.
/// In this control scheme X release reloads and a long hold holsters.
#[derive(Default)]
pub(super) struct Combat {
    cycling: usize,
    stimpak_wait: f32,
    shot_wait: f32,
}

pub(super) fn has_ranged_ammo(v: &View<'_>) -> bool {
    let r = v.rpg;
    r.inventory.iter().any(|it| {
        let Some(w) = v.esm.weapons.get(&it.form_id) else {
            return false;
        };
        if it.count == 0
            || w.is_melee()
            || w.is_explosive()
            || is_thrown(w)
            || is_scripted_device(v.esm, w)
        {
            return false;
        }
        let clip = r.ammo_in_clip.get(&it.form_id).copied().unwrap_or_default();
        let spare = r
            .active_weapon_ammo_id(v.esm, it.form_id)
            .map_or(0, |id| r.item_count(id));
        clip.saturating_add(spare) >= rounds_per_attack(w).max(1)
    })
}

// Prefer a firearm with enough rounds for a shot. The ordinary weapon cycle
// includes an empty slot, so keep cycling past it if a blade is available.
fn melee_ready(v: &View<'_>) -> bool {
    let r = v.rpg;
    if let Some(id) = r.equipped_weapon {
        let Some(w) = v.esm.weapons.get(&id) else {
            return false;
        };
        if !w.is_melee() || w.is_explosive() {
            return false;
        }
        // Keep heavy melee weapons (e.g. Super Sledge, dmg 70) equipped against high-DT foes
        // even when carrying low-damage sidearm ammo.
        if w.base_damage >= 50 {
            return true;
        }
    }
    !r.inventory.iter().any(|it| {
        let Some(w) = v.esm.weapons.get(&it.form_id) else {
            return false;
        };
        if it.count == 0 || w.is_explosive() || is_thrown(w) || is_scripted_device(v.esm, w) {
            return false;
        }
        if w.is_melee() {
            return r.equipped_weapon.is_none();
        }
        let clip = r.ammo_in_clip.get(&it.form_id).copied().unwrap_or_default();
        let spare = r
            .active_weapon_ammo_id(v.esm, it.form_id)
            .map_or(0, |id| r.item_count(id));
        clip.saturating_add(spare) >= rounds_per_attack(w).max(1)
    })
}

// Nav has already checked the reticle, other actors and intervening cover.
// Keep its steering around obstacles. When lined up, close the gap instead
// of backing away or firing from beyond the equipped weapon's reach.
fn melee_input(mut pad: InputFrame, in_reach: bool, safe_step: bool, ready: bool) -> InputFrame {
    if pad.lt <= 0.35 {
        pad.rt = 0.;
        return pad;
    }
    let aligned = pad.rt > 0.35;
    pad.lt = 0.;
    pad.ly = if aligned && !in_reach && safe_step {
        -1.
    } else {
        0.
    };
    pad.rt = if aligned && in_reach && ready { 1. } else { 0. };
    pad
}

impl Combat {
    pub(super) fn emergency_stimpak(
        &mut self,
        v: &View<'_>,
        dt: f32,
        threshold: f32,
    ) -> Option<InputFrame> {
        self.stimpak_wait -= dt;
        let r = v.rpg;
        if r.hp < r.max_hp * threshold
            && self.stimpak_wait <= 0.0
            && r.inventory
                .iter()
                .any(|it| it.count > 0 && openbryo_world::rpg::is_engine_stimpak(v.esm, it.form_id))
        {
            self.stimpak_wait = if r.hp < r.max_hp * 0.55 { 0.08 } else { 0.25 };
            Some(InputFrame::press(CONTROLLER_BUTTON_DPAD_UP))
        } else {
            None
        }
    }

    pub(super) fn engage(
        &mut self,
        v: &View<'_>,
        mut pad: InputFrame,
        dt: f32,
        threat: Option<u32>,
    ) -> Result<InputFrame, String> {
        if let Some(pad) = self.emergency_stimpak(v, dt, 0.6) {
            return Ok(pad);
        }
        let r = v.rpg;
        self.shot_wait -= dt;
        // Bottles and scripted devices still require the ranged action.
        if let (Some(id), Some(w)) = (threat, v.world) {
            if melee_ready(v) {
                let target = w
                    .runtimes
                    .iter()
                    .find(|a| a.form_id == id && a.is_alive_active())
                    .ok_or("Lost the close combat target")?;
                self.cycling = 0;
                let attack = PlayerAttack::equipped(v.esm, r, false, StealthMovementKind::Still);
                let eye = w.player.eye_pos();
                let heading = crate::camera_from_player(&w.player, &w.scene, 70.).forward();
                let reach = openbryo_world::combat::melee_ray_range(attack.range, heading.z);
                let in_reach = target
                    .world_aabb
                    .intersects_ray(eye, heading, reach)
                    .is_some();
                let foot = w.player.foot_pos;
                let ahead = foot.add(heading.scale(45.));
                let safe_step = w
                    .scene
                    .collider
                    .ground_height_below(ahead.x, ahead.y, foot.z + 35., 95.)
                    .is_some();
                pad = melee_input(pad, in_reach, safe_step, self.shot_wait <= 0.);
                if pad.rt > 0.35 {
                    self.shot_wait = attack.cooldown.max(dt * 2.);
                    println!(
                        "[pad] melee target={id:08X} weapon={:X?} reach={:.1}",
                        attack.weapon, attack.range
                    );
                }
                return Ok(pad);
            }
        }
        let status = r.equipped_weapon_ammo_status(v.esm);
        let firearm = r
            .equipped_weapon
            .and_then(|id| v.esm.weapons.get(&id))
            .filter(|w| !w.is_explosive() && !w.is_melee());
        let cost = firearm.map_or(1, |w| rounds_per_attack(w).max(1));
        if firearm.is_none()
            || status
                .as_ref()
                .is_none_or(|(_, clip, spare, _)| clip.saturating_add(*spare) < cost)
        {
            self.cycling += 1;
            if self.cycling > r.inventory.len() + 1 {
                return Err("Out of ranged weapons or ammunition".into());
            }
            return Ok(InputFrame::press(CONTROLLER_BUTTON_DPAD_RIGHT));
        }
        self.cycling = 0;
        if r.weapon_holstered || status.as_ref().is_some_and(|(_, clip, _, _)| *clip < cost) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_attack_waits_for_range_visibility_and_cooldown() {
        let aim = InputFrame {
            rx: -0.3,
            ry: 0.2,
            lt: 1.,
            rt: 1.,
            ly: 0.8,
            ..Default::default()
        };
        let close = melee_input(aim, false, true, true);
        assert_eq!((close.ly, close.rt, close.lt), (-1., 0., 0.));
        let cliff = melee_input(aim, false, false, true);
        assert_eq!((cliff.ly, cliff.rt), (0., 0.));
        let turn = melee_input(InputFrame { rt: 0., ..aim }, true, true, true);
        assert_eq!((turn.ly, turn.rt, turn.rx), (0., 0., aim.rx));
        let firing = melee_input(aim, true, true, true);
        assert_eq!((firing.ly, firing.rt, firing.lt), (0., 1., 0.));
        let cooldown = melee_input(aim, true, true, false);
        assert_eq!((cooldown.ly, cooldown.rt), (0., 0.));
        let detour = InputFrame {
            lx: -0.8,
            ly: -0.2,
            ..Default::default()
        };
        assert_eq!(melee_input(detour, false, true, true), detour);
        assert_eq!(
            melee_input(InputFrame { rt: 1., ..detour }, true, true, true),
            detour
        );
    }
}
