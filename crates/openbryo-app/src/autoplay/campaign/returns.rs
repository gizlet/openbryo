//! The Data list is sorted by localized marker names. Look up the live row by
//! FormID, then select it on the pad. Observe the same action during replay.
use super::{AppOverlay, InputFrame, View};
use crate::{PipBoyState, PipBoyTab, Vec3};
use openbryo_gfx::sdl::*;
use openbryo_world::worldmap::PROXIMITY_DISCOVERY_RADIUS;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Returns {
    visited: BTreeSet<u32>,
    destination: Option<u32>,
    pending: Option<(u32, f64, u64)>,
}

// The three Data actions after the quest rows are Radio, Save and Load.
fn travel_index(row: usize, quests: usize) -> Result<Option<usize>, String> {
    match row.checked_sub(quests) {
        None | Some(0) => Ok(None),
        Some(1 | 2) => Err("Data save/load action during continuous route".into()),
        Some(i) => Ok(Some(i - 3)),
    }
}

fn direction(current: usize, target: usize, count: usize) -> i32 {
    let down = (count + target - current) % count;
    if down == 0 {
        CONTROLLER_BUTTON_A
    } else if down <= count / 2 {
        CONTROLLER_BUTTON_DPAD_DOWN
    } else {
        CONTROLLER_BUTTON_DPAD_UP
    }
}

impl Returns {
    fn distance(v: &View<'_>, id: u32) -> Option<f32> {
        let w = v.world?;
        let marker = v.esm.find_map_marker_by_id(id)?;
        if w.scene.is_interior || marker.world_id != v.esm.find_world(&w.world_edid)?.form_id {
            return None;
        }
        Some(super::super::nav::dist(
            w.player.foot_pos,
            Vec3::from_array(marker.pos),
        ))
    }

    fn arrival_distance(v: &View<'_>, id: u32) -> Option<f32> {
        let w = v.world?;
        let marker = v.esm.find_map_marker_by_id(id)?;
        if w.scene.is_interior || marker.world_id != v.esm.find_world(&w.world_edid)?.form_id {
            return None;
        }
        Some(super::super::nav::dist(
            w.player.foot_pos,
            Vec3::from_array(marker.fast_travel_pos()),
        ))
    }

    pub(super) fn finish(&self) -> Result<(), String> {
        if let Some((id, _, frame)) = self.pending {
            return Err(format!(
                "No arrival observed for Data marker {id:08X} on frame {frame}"
            ));
        }
        Ok(())
    }

    pub(super) fn observe(&mut self, v: &View<'_>, frame: u64) -> Result<(), String> {
        let Some(w) = v.world else {
            return self.finish();
        };
        if let Some((id, start, input)) = self.pending {
            let hours = v.rpg.total_game_hours - start;
            if frame != input
                || !hours.is_finite()
                || hours < 0.5
                || Self::arrival_distance(v, id).is_none_or(|d| d > PROXIMITY_DISCOVERY_RADIUS)
            {
                return Err(format!(
                    "Data travel {id:08X} did not arrive, hours={hours} cell={} at {:?}",
                    w.current_cell, w.player.foot_pos
                ));
            }
            self.pending = None;
            println!(
                "[travel] f={frame} arrived={id:08X} hours={hours:.3} cell={} at {:?}",
                w.current_cell, w.player.foot_pos
            );
        }
        if !w.scene.is_interior && self.visited.len() < v.rpg.discovered_map_markers.len() {
            let mut new: Vec<_> = v
                .rpg
                .discovered_map_markers
                .iter()
                .copied()
                .filter(|id| {
                    !self.visited.contains(id)
                        && Self::distance(v, *id).is_some_and(|d| d <= PROXIMITY_DISCOVERY_RADIUS)
                })
                .collect();
            new.sort_unstable();
            for id in new {
                self.visited.insert(id);
                println!(
                    "[travel] f={frame} visited={id:08X} discovered=true at {:?}",
                    w.player.foot_pos
                );
            }
        }
        Ok(())
    }

    fn available(&self, v: &View<'_>, id: u32) -> bool {
        self.visited.contains(&id)
            && v.rpg.discovered_map_markers.contains(&id)
            && v.rpg.fast_travel_enabled
            && v.rpg.is_ref_enabled(v.esm, id)
            && v.world.is_some_and(|w| {
                !w.scene.is_interior
                    && !w.player.is_swimming
                    && !w.director.player_controls.pipboy_disabled
                    && v.esm
                        .find_world(&w.world_edid)
                        .is_some_and(|wrld| wrld.can_fast_travel())
                    && !w.runtimes.iter().any(|rt| {
                        rt.is_alive_active()
                            && rt.hostile
                            && rt.pos.sub(w.player.foot_pos).length() < 1600.
                    })
            })
    }

    pub(super) fn request(&mut self, v: &View<'_>, id: u32) -> Option<InputFrame> {
        if !self.available(v, id)
            || Self::distance(v, id).is_some_and(|d| d < 8000.)
            || Self::arrival_distance(v, id).is_some_and(|d| d < 8000.)
        {
            return None;
        }
        self.destination = Some(id);
        Some(InputFrame::press(CONTROLLER_BUTTON_B))
    }

    pub(super) fn menu(&mut self, v: &View<'_>, pb: &PipBoyState) -> Option<InputFrame> {
        let id = self.destination?;
        if pb.tab != PipBoyTab::Data {
            return Some(InputFrame::press(CONTROLLER_BUTTON_RIGHTSHOULDER));
        }
        if pb.data_sub != 0 {
            return Some(InputFrame::press(CONTROLLER_BUTTON_DPAD_LEFT));
        }
        let rows = v.rpg.discovered_fast_travel_targets(v.esm);
        let offset = v.rpg.quests.len() + 3;
        let Some(i) = rows
            .iter()
            .position(|m| m.form_id == id)
            .filter(|_| self.available(v, id))
        else {
            self.destination = None;
            return Some(InputFrame::press(CONTROLLER_BUTTON_B));
        };
        let button = direction(pb.data_selected, offset + i, offset + rows.len());
        if button == CONTROLLER_BUTTON_A {
            self.destination = None;
        }
        Some(InputFrame::press(button))
    }

    pub(super) fn check_input(
        &mut self,
        v: &View<'_>,
        previous: InputFrame,
        next: InputFrame,
        frame: u64,
    ) -> Result<(), String> {
        let AppOverlay::PipBoy(pb) = v.overlay else {
            return Ok(());
        };
        if pb.tab != PipBoyTab::Data
            || pb.data_sub != 0
            || !next.held(CONTROLLER_BUTTON_A)
            || previous.held(CONTROLLER_BUTTON_A)
        {
            return Ok(());
        }
        if next != InputFrame::press(CONTROLLER_BUTTON_A) {
            return Err("Ambiguous simultaneous Data navigation and acceptance".into());
        }
        if let Some(i) = travel_index(pb.data_selected, v.rpg.quests.len())? {
            let rows = v.rpg.discovered_fast_travel_targets(v.esm);
            let id = rows.get(i).ok_or("Missing Data travel row")?.form_id;
            if !self.available(v, id) {
                return Err(format!("Unvisited or unavailable Data marker {id:08X}"));
            }
            println!(
                "[travel] f={frame} A on Data row={} marker={id:08X} discovered=true",
                pb.data_selected
            );
            self.pending = Some((id, v.rpg.total_game_hours, frame));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn final_input_cannot_leave_a_return_trip_unverified() {
        let mut trips = Returns::default();
        assert!(trips.finish().is_ok());
        trips.pending = Some((0x000c_defa, 8.0, 27));
        assert!(trips.finish().unwrap_err().contains("000CDEFA"));
        assert!(trips.finish().is_err());
    }

    #[test]
    fn data_rows_never_accept_save_or_load() {
        for quests in [0, 1, 25, 96] {
            assert_eq!(travel_index(quests, quests), Ok(None));
            assert!(travel_index(quests + 1, quests).is_err());
            assert!(travel_index(quests + 2, quests).is_err());
            for i in 0..21 {
                assert_eq!(travel_index(quests + 3 + i, quests), Ok(Some(i)));
            }
        }
    }
    #[test]
    fn menu_scrolls_to_exact_destination_including_wraparound() {
        for count in [5, 17, 48, 91] {
            for target in 3..count {
                for mut current in 0..count {
                    for _ in 0..count {
                        current = match direction(current, target, count) {
                            CONTROLLER_BUTTON_A => break,
                            CONTROLLER_BUTTON_DPAD_UP => (current + count - 1) % count,
                            CONTROLLER_BUTTON_DPAD_DOWN => (current + 1) % count,
                            _ => unreachable!(),
                        };
                    }
                    assert_eq!(current, target);
                    assert_eq!(direction(current, target, count), CONTROLLER_BUTTON_A);
                }
            }
        }
    }
}
