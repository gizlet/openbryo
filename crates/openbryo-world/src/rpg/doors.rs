//! A saved opening is keyed by placed reference. Restore only at scene load,
//! before spawn and OnLoad. The ordinary animation owns progress thereafter.
use super::RpgState;
use crate::physics::SpatialCollider;
use crate::scene::{Scene, SwingDoorInstance};
use openbryo_formats::esm::EsmIndex;

// Existing GECK SetOpenState storage. SaveData serializes this slot and
// remaps its owner on load. Store only terminal states (open=1, closed=3).
const OPEN_STATE: u16 = 0xff01;

impl RpgState {
    pub(crate) fn remember_open_state(&mut self, id: u32, open: bool) {
        if id != 0 {
            self.script_locals
                .insert((id, OPEN_STATE), if open { 1. } else { 3. });
        }
    }

    pub(crate) fn remembered_open_state(&self, id: u32) -> Option<bool> {
        match *self.script_locals.get(&(id, OPEN_STATE))? {
            1. => Some(true),
            3. => Some(false),
            _ => None,
        }
    }
}

impl SwingDoorInstance {
    /// Used by ordinary activation and successful lockpicking. Save the new
    /// target immediately, including during the first frame of a closing leaf.
    pub fn set_player_open(&mut self, state: &mut RpgState, open: bool) {
        state.remember_open_state(self.refr_form_id, open);
        self.is_open = open;
    }

    /// Keep the same leaf threshold at scene creation, on the per-frame
    /// visibility refresh and at the crossing of the animation threshold.
    pub fn sync_collision(&self, collider: &mut SpatialCollider, esm: &EsmIndex, state: &RpgState) {
        let id = self.refr_form_id;
        let disabled = self.open_progress > 0.35
            || !state.is_ref_enabled(esm, id)
            || state.destroyed_refs.contains(&id)
            || state.picked_up_refs.contains(&id);
        collider.set_ref_disabled(id, disabled);
    }

    fn restore(&mut self, state: &RpgState) {
        if let Some(open) = state.remembered_open_state(self.refr_form_id) {
            self.is_open = open;
            self.open_progress = if open { 1. } else { 0. };
        }
    }
}

impl Scene {
    pub fn restore_swing_doors(&mut self, esm: &EsmIndex, state: &RpgState) {
        for door in &mut self.swing_doors {
            door.restore(state);
            door.sync_collision(&mut self.collider, esm, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::SaveData;
    use crate::script::{ScriptContext, ScriptVm, FN_SET_OPEN_STATE};
    use openbryo_formats::math::{Aabb, Vec3};

    fn door(id: u32) -> SwingDoorInstance {
        SwingDoorInstance {
            refr_form_id: id,
            base_id: 0x200,
            name: String::new(),
            pos: Vec3::new(0., 0., 0.),
            rot: [0.; 3],
            rot_z: 0.,
            scale: 1.,
            open_duration: 0.5,
            aabb: Aabb::EMPTY,
            open_sound_path: None,
            close_sound_path: None,
            lock: None,
            owner_id: None,
            is_open: false,
            open_progress: 0.,
            parts: vec![],
        }
    }

    fn by_script(esm: &EsmIndex, state: &mut RpgState, id: u32, open: bool) {
        let mut code = FN_SET_OPEN_STATE.to_le_bytes().to_vec();
        code.extend([7, 0, 1, 0, b'n', u8::from(open), 0, 0, 0]);
        let out = ScriptVm::execute(
            &code,
            &[],
            esm,
            state,
            &ScriptContext {
                owner_id: id,
                self_ref_id: id,
                ..Default::default()
            },
        );
        assert_eq!(out.open_state_requests, [(id, open)]);
    }

    fn reload(esm: &EsmIndex, rpg: &RpgState) -> RpgState {
        let save = SaveData::from_runtime("Room", "", [0.; 3], 0., 0., true, 12., rpg);
        SaveData::from_json(&save.to_json())
            .unwrap()
            .into_rpg_state(esm)
    }

    #[test]
    fn a_player_close_supersedes_a_script_open_across_save_and_reentry() {
        let esm = crate::portal::make_two_interior_esm();
        let mut state = RpgState::default();
        by_script(&esm, &mut state, 41, true);
        let mut a = door(41);
        let mut b = door(42);
        a.restore(&state);
        b.restore(&state);
        assert_eq!((a.is_open, a.open_progress), (true, 1.));
        assert!(!b.is_open);
        a.set_player_open(&mut state, false);
        assert_eq!((a.is_open, a.open_progress), (false, 1.)); // still animating
        let mut loaded = reload(&esm, &state);
        a.restore(&loaded);
        assert_eq!((a.is_open, a.open_progress), (false, 0.));
        a.set_player_open(&mut loaded, true);
        let mut fresh = door(41);
        fresh.restore(&reload(&esm, &loaded));
        assert_eq!((fresh.is_open, fresh.open_progress), (true, 1.));
        by_script(&esm, &mut loaded, 41, false);
        fresh.restore(&reload(&esm, &loaded));
        assert_eq!((fresh.is_open, fresh.open_progress), (false, 0.));
    }

    #[test]
    fn repeated_collision_sync_keeps_the_leaf_threshold_and_visibility() {
        let esm = crate::portal::make_two_interior_esm();
        let mut state = RpgState::default();
        let mut d = door(41);
        let mut collider = SpatialCollider::default();
        collider.add_triangle_tagged(
            Vec3::new(-1., 0., 0.),
            Vec3::new(1., 0., 0.),
            Vec3::new(0., 0., 2.),
            5,
            41,
        );
        let solid = |c: &SpatialCollider| {
            c.raycast_surface(Vec3::new(0., -1., 1.), Vec3::new(0., 1., 0.), 2.)
                .and_then(|s| s.reference)
        };
        for (progress, hit) in [(0.35, Some(41)), (0.36, None), (1., None), (0., Some(41))] {
            d.open_progress = progress;
            collider.clear_disabled_refs();
            d.sync_collision(&mut collider, &esm, &state);
            assert_eq!(solid(&collider), hit);
        }
        state.disabled_refs.insert(41);
        d.sync_collision(&mut collider, &esm, &state);
        assert_eq!(solid(&collider), None);
        state.disabled_refs.remove(&41);
        state.destroyed_refs.insert(41);
        d.sync_collision(&mut collider, &esm, &state);
        assert_eq!(solid(&collider), None);
        state.destroyed_refs.remove(&41);
        d.sync_collision(&mut collider, &esm, &state);
        assert_eq!(solid(&collider), Some(41));
    }
}
