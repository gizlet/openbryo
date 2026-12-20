//! Follow the bomber objective out into Lake Mead. There is no walkable NAVM
//! below the lake surface. Use the normal look, swim and interact controls.
use super::{active, dist, row, target, Goal, InputFrame, Vec3, View};
use crate::{camera_from_player, compute_look_hit_filtered, LookHit};
use openbryo_gfx::sdl::*;

pub(super) const FRONT_ROAD: u32 = 0x000c_defa;
pub(super) const REST_STOP: u32 = 0x000f_4cbd;
const LAKE_LAS_VEGAS: u32 = 0x000c_deff;
const CRASH: u32 = 0x0010_0636;
const WINGS: [u32; 2] = [0x0010_063a, 0x0010_0637];
const BALLAST: u32 = 0x0010_0634;
const ATTACH: u32 = 0x0010_063d;
const REBREATHER: u32 = 0x0010_0633;
const SHORE: u32 = 0x0014_f513;
const DEPLOYER: u32 = 0x0010_063c;
const DETONATOR: u32 = 0x0014_c068;

fn script_value(v: &View<'_>, id: u32, name: &str) -> Result<f32, String> {
    let key = super::super::variable(v.esm, id, name)?;
    Ok(v.rpg.script_locals.get(&key).copied().unwrap_or_default())
}

pub(super) fn prompt(v: &View<'_>, rid: u32, m: &crate::MessageBoxState) -> Option<InputFrame> {
    let quest = v.esm.find_quest_by_edid("VMS15")?;
    let record = v.esm.messages.get(&ATTACH)?;
    if !WINGS.contains(&rid)
        || !active(v, quest.form_id, 40)
        || v.rpg.item_count(BALLAST) == 0
        || record.cleaned_desc() != m.body
    {
        return None;
    }
    let choice = m.button_indices.iter().position(|&id| id == 0)?;
    if m.buttons.get(choice) != record.buttons.first() {
        return None;
    }
    if choice == m.selected {
        println!("[route] attach ballast wing={rid:08X} message={ATTACH:08X} ITXT=0");
    }
    Some(row(m.selected, choice, CONTROLLER_BUTTON_A))
}

// The two sockets are on opposite sides of a solid fuselage. Swim forward
// and above the first wing, then descend behind the other trailing edge.
fn wing_approach(esm: &crate::EsmIndex, next: u32) -> Result<[Vec3; 3], String> {
    let wing = |id| {
        esm.persistent_positions
            .get(&id)
            .copied()
            .map(Vec3::from_array)
            .ok_or_else(|| format!("Missing wing placement {id:08X}"))
    };
    let left = wing(WINGS[0])?;
    let right = wing(WINGS[1])?;
    let span = right.sub(left);
    let forward = Vec3::new(span.y, -span.x, 0.).normalize_or_zero();
    let (from, to) = if next == WINGS[1] {
        (left, right)
    } else {
        (right, left)
    };
    let out = to.sub(from).normalize_or_zero();
    let high = Vec3::Z.scale(830.);
    let behind = to.sub(forward.scale(220.));
    Ok([
        from.sub(out.scale(320.)).add(forward.scale(650.)).add(high),
        behind.add(high),
        behind.add(Vec3::Z.scale(87.)),
    ])
}

// Unlike goal selection, this observation also runs while replaying a tape.
#[derive(PartialEq)]
struct Observation {
    objective: i32,
    carried: u32,
    deployed: f32,
    floated: f32,
    shore: f32,
    equipped: bool,
    breathing: bool,
}

impl super::Pilot {
    pub(in super::super) fn observe_lake(
        &mut self,
        v: &View<'_>,
        frame: u64,
        previous: InputFrame,
    ) -> Result<(), String> {
        let Some(w) = v.world else { return Ok(()) };
        let quest = v
            .esm
            .find_quest_by_edid("VMS15")
            .ok_or("Missing Volare quest")?;
        let id = quest.form_id;
        let Some(objective) = [40, 45, 50].into_iter().find(|&index| active(v, id, index)) else {
            return Ok(());
        };
        let sample = Observation {
            objective,
            carried: v.rpg.item_count(BALLAST),
            deployed: script_value(v, id, "BallastDeployed")?,
            floated: script_value(v, id, "PlaneFloated")?,
            shore: script_value(v, id, "bAtLocation")?,
            equipped: v.rpg.equipped_weapon == Some(DETONATOR),
            breathing: v.rpg.can_breathe_underwater(v.esm),
        };
        let shot = previous.rt > 0.5 && sample.equipped;
        if self.nellis.lake.observed.as_ref() != Some(&sample) || shot {
            println!("[lake] f={frame} QOBJ={objective} carried={} deployed={} floated={} shore={} breathing={} device={} A={} RT={shot} at {:?}",
                sample.carried, sample.deployed, sample.floated, sample.shore, sample.breathing, sample.equipped,
                previous.held(CONTROLLER_BUTTON_A), w.player.foot_pos);
            self.nellis.lake.observed = Some(sample);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Lake {
    observed: Option<Observation>,
    next_road: usize,
    next_swim: usize,
    last_wing: Option<u32>,
    back_at_gate: bool,
    prev_weapon: Option<u32>,
    fired: bool,
    last: Option<(i32, u32)>,
    closest: f32,
    stalled: f32,
}

impl Lake {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        id: u32,
        objective: i32,
        offered: &[u32],
    ) -> Result<Option<(u32, Goal)>, String> {
        let w = v.world.ok_or("Missing world at Lake Mead")?;
        let foot = w.player.foot_pos;
        let approach = |rid| target(v, rid, false, false).map(|(g, _)| (rid, g));
        let marker = |rid| {
            v.esm
                .find_map_marker_by_id(rid)
                .map(|m| Vec3::from_array(m.pos))
                .ok_or_else(|| format!("Missing road marker {rid:08X}"))
        };
        let count = v.rpg.item_count(BALLAST);
        if self.last != Some((objective, count)) {
            self.last = Some((objective, count));
            println!("[route] Lake Mead QOBJ={objective} carried={count} deployed={} floated={} shore={}",
                script_value(v,id,"BallastDeployed")?, script_value(v,id,"PlaneFloated")?, script_value(v,id,"bAtLocation")?);
            self.next_swim = 0;
            self.closest = 0.;
            self.stalled = 0.;
        }
        match objective {
            40 if offered.contains(&CRASH) => {
                // Leave by Raquel's gate. The southeast rail siding is fenced.
                // Return to the roadside stop visited on the way to Freeside.
                // Follow the west shore below the canyon and gypsum quarry.
                let roads = [
                    (FRONT_ROAD, 170.),
                    (REST_STOP, 850.),
                    (LAKE_LAS_VEGAS, 1200.),
                ];
                while let Some(&(rid, radius)) = roads.get(self.next_road) {
                    if w.scene.is_interior || dist(foot, marker(rid)?) > radius {
                        return Ok(approach(rid));
                    }
                    self.next_road += 1;
                }
                // Only a live wing prompt can be used. The marker guides us
                // across the surface while the aircraft is still streaming in.
                let wing = WINGS
                    .iter()
                    .filter_map(|&rid| {
                        let (g, d) = target(v, rid, false, false)?;
                        (matches!(g, Goal::Activator(_)) && !v.rpg.destroyed_refs.contains(&rid))
                            .then_some((rid, g, d))
                    })
                    .min_by(|a, b| a.2.total_cmp(&b.2));
                Ok(wing.map(|(rid, g, _)| (rid, g)).or_else(|| approach(CRASH)))
            }
            45 if offered.contains(&DEPLOYER) => {
                // Walking to the real shore trigger lets OnTriggerEnter arm
                // the device. Never press A on the hidden deployer itself.
                let shore = w
                    .scene
                    .triggers
                    .iter()
                    .find(|t| t.form_id == SHORE)
                    .map(|t| t.pos)
                    .or_else(|| {
                        v.esm
                            .persistent_positions
                            .get(&DEPLOYER)
                            .copied()
                            .map(Vec3::from_array)
                    })
                    .ok_or("Missing tow winch location")?;
                Ok(Some((SHORE, Goal::Reach(shore))))
            }
            50 => {
                if !self.back_at_gate {
                    if dist(foot, marker(FRONT_ROAD)?) > 170. {
                        return Ok(approach(FRONT_ROAD));
                    }
                    self.back_at_gate = true;
                }
                Ok(offered.iter().copied().find_map(approach))
            }
            _ => Err(format!(
                "Missing Volare target for QOBJ {objective}: {offered:X?}"
            )),
        }
    }

    pub(super) fn controls(
        &mut self,
        v: &View<'_>,
        rid: u32,
        goal: Goal,
        dt: f32,
        equip: &mut Option<u32>,
    ) -> Result<Option<InputFrame>, String> {
        let w = v.world.ok_or("Missing world at Lake Mead")?;
        let p = &w.player;
        let director = &w.director.player_controls;
        let mut select = |item| {
            if v.rpg.item_count(item) == 0 || director.pipboy_disabled {
                return Err(format!(
                    "Cannot select {item:08X} in the Pip-Boy at Lake Mead"
                ));
            }
            *equip = Some(item);
            Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)))
        };
        if self.fired && rid != SHORE {
            if let Some(id) = self.prev_weapon.take() {
                if v.rpg.equipped_weapon != Some(id) && v.rpg.item_count(id) > 0 {
                    return select(id);
                }
            }
        }
        if rid != SHORE && rid != CRASH && !WINGS.contains(&rid) {
            return Ok(None);
        }
        if rid != SHORE
            && v.rpg.equipped_armor != Some(REBREATHER)
            && v.rpg.item_count(REBREATHER) > 0
        {
            return select(REBREATHER);
        }
        if rid == SHORE && !p.is_swimming {
            let quest = v
                .esm
                .find_quest_by_edid("VMS15")
                .ok_or("Missing Volare quest")?;
            if active(v, quest.form_id, 45)
                && script_value(v, quest.form_id, "bAtLocation")? == 1.
                && w.scene
                    .triggers
                    .iter()
                    .any(|t| t.form_id == SHORE && t.contains_actor(p.foot_pos))
            {
                if v.rpg.equipped_weapon != Some(DETONATOR) {
                    self.prev_weapon = v.rpg.equipped_weapon;
                    return select(DETONATOR);
                }
                if !self.fired && !director.fighting_disabled {
                    self.fired = true;
                    println!(
                        "[route] RT {DETONATOR:08X} QOBJ=45 bAtLocation=1 at {:?}",
                        p.foot_pos
                    );
                    return Ok(Some(InputFrame {
                        rt: 1.,
                        ..InputFrame::default()
                    }));
                }
                self.stalled += dt;
                if self.stalled > 5. {
                    return Err("No shore response after firing Loyal's detonator".into());
                }
                return Ok(Some(InputFrame::default()));
            }
        }
        if !p.is_swimming {
            return Ok(None);
        }
        let destination = match goal {
            Goal::Activator(i) => w.scene.activators[i].aabb.center(),
            Goal::Reach(pos) => pos,
            _ => return Ok(None),
        };
        let eye = p.eye_pos();
        let mut target = destination;
        if let Some(last) = self.last_wing {
            let next = if last == WINGS[0] { WINGS[1] } else { WINGS[0] };
            let count = if rid == SHORE {
                1
            } else if rid == next {
                3
            } else {
                0
            };
            if self.next_swim < count {
                let points = if rid == SHORE {
                    // Rise through the same opening used for the descent.
                    let above = wing_approach(v.esm, last)?[1];
                    [above; 3]
                } else {
                    wing_approach(v.esm, next)?
                };
                while self.next_swim < count {
                    let waypoint = points[self.next_swim];
                    let radius = if self.next_swim == 0 { 95. } else { 38. };
                    if waypoint.sub(eye).length() > radius {
                        target = waypoint;
                        break;
                    }
                    self.next_swim += 1;
                    self.closest = 0.;
                    self.stalled = 0.;
                }
            }
        }
        let range = target.sub(eye).length();
        if self.closest == 0. || range + 25. < self.closest {
            if self.closest == 0. || (self.closest / 500.).floor() != (range / 500.).floor() {
                println!("[route] swim toward={rid:08X} leg={} range={range:.1} depth={:.1} breath={:.1} breathing={} armor={:X?} at {:?}",
                    self.next_swim, p.submerged_depth, v.rpg.breath_secs, v.rpg.can_breathe_underwater(v.esm), v.rpg.equipped_armor, p.foot_pos);
            }
            self.closest = range;
            self.stalled = 0.;
        } else {
            self.stalled += dt;
            if self.stalled > 15. {
                return Err(format!(
                    "No swim progress at {:?} toward {rid:08X} {target:?} range={range:.1}",
                    p.foot_pos
                ));
            }
        }
        if let Goal::Activator(i) = goal {
            let hit = compute_look_hit_filtered(
                &camera_from_player(p, &w.scene, 70.),
                &w.scene,
                &w.runtimes,
                &v.rpg.picked_up_refs,
                |id| !v.rpg.destroyed_refs.contains(&id) && v.rpg.is_ref_enabled(v.esm, id),
            );
            if matches!(hit, LookHit::Activator(j) if i == j) && !director.activate_disabled {
                self.last_wing = Some(rid);
                let range = destination.sub(eye).length();
                println!(
                    "[pad] A wing={rid:08X} {hit:?} at {:?} range={range:.1}",
                    p.foot_pos
                );
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_A)));
            }
        }
        let mut pad = InputFrame::default();
        let horizontal = dist(eye, target);
        let inbound = rid == SHORE && target == destination;
        let mut look = target;
        if !inbound && horizontal > 2200. {
            look.z = eye.z;
        }
        let (yaw, pitch) = super::super::super::nav::aim(&mut pad, w, look, dt);
        if yaw.abs() < 35. && pitch.abs() < 20. {
            pad.ly = -(range / 160.).clamp(0.25, 1.);
        }
        if (inbound && (p.submerged_depth > 80. || horizontal < 1300.))
            || (horizontal > 2200. && p.is_underwater)
        {
            pad.buttons |= 1 << CONTROLLER_BUTTON_Y;
        } else if horizontal < 2200. && eye.z - target.z > horizontal.max(180.) {
            pad.buttons |= 1 << CONTROLLER_BUTTON_LEFTSHOULDER;
        }
        Ok(Some(pad))
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for id in [FRONT_ROAD, REST_STOP, LAKE_LAS_VEGAS, CRASH] {
        assert!(esm.find_map_marker_by_id(id).is_some());
    }
    let q = esm.find_quest_by_edid("VMS15").unwrap();
    for (index, marker) in [(40, CRASH), (45, DEPLOYER)] {
        assert!(q
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&marker)));
    }
    for name in ["BallastDeployed", "PlaneFloated", "bAtLocation"] {
        super::super::variable(esm, q.form_id, name).unwrap();
    }
    for id in WINGS {
        let [first, across, descent] = wing_approach(esm, id).unwrap();
        let wing = Vec3::from_array(esm.persistent_positions[&id]);
        assert!(dist(first, wing) > dist(across, wing));
        assert!(first.z > wing.z && across.z > wing.z && descent.z < across.z);
    }
    assert!(esm.persistent_positions.contains_key(&DEPLOYER));
    assert!(esm.armors.contains_key(&REBREATHER));
    assert!(esm.weapons.contains_key(&DETONATOR));
    assert!(esm.messages[&ATTACH]
        .buttons
        .first()
        .is_some_and(|b| !b.trim().is_empty()));
}
