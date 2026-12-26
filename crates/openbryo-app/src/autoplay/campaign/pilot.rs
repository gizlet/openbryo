//! Pick ordinary pad actions for the currently selected QA objective. All
//! positions, door hops, live actors and available choices come from the view.
use super::super::{
    combat::Combat,
    nav::{dist, Goal, Nav},
};
use super::{active, AppOverlay, Evidence, InputFrame, Plan, Route, View};
use crate::{CharGenHookRequest, LootSource, Skill, Vec3};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::*;
use openbryo_world::script::{scda_calls_function, FN_SHOW_BARTER_MENU};

mod caesar;
mod dam;
mod debrief;
mod dialogue;
mod fort;
mod gomorrah;
mod kings;
mod lake;
mod lucky38;
mod nellis;
mod regulators;
mod republic;
mod restock;
mod side_bets;
mod substation;
mod takeover;
mod travel;
mod ultra_luxe;
mod valley;
mod walk;
mod warning;
mod weather;
use dialogue::conversation;
pub(super) use nellis::recruiting;
use travel::objective;
pub(super) use travel::target;

// Leave a health margin under fire on Primm's exposed approach. Earn the
// remaining Speech points before questioning the deputy.
const MAIN_BUILD: [u8; 7] = [4, 3, 8, 6, 10, 6, 3];
const GREETER_TOPIC: &str = "VFreeformFreesideVFSSecuritronGreeterTopic003";

#[derive(Default)]
pub(super) struct Pilot {
    nav: Nav,
    combat: Combat,
    nellis: nellis::Nellis,
    republic: republic::Road,
    valley: valley::Road,
    valley_visit: valley::Visit,
    substation: substation::Visit,
    restock: restock::Restock,
    caesar: caesar::Caesar,
    power: dam::Receipt,
    terrace: ultra_luxe::Approach,
    house_investigation: republic::omertas::Investigation,
    kings: Option<kings::Observation>,
    demo: lucky38::Demonstration,
    visit: fort::Visit,
    regulators: regulators::Observation,
    pub(super) custody: debrief::Custody,
    pub(super) returns: super::returns::Returns,
    delay: f32,
    waiting: f32,
    attempts: std::collections::BTreeMap<u32, u8>,
    vats_wait: f32,
    level_menu_attempts: u8,
    bought_supplies: bool,
    heal_item: Option<u32>,
    equip_item: Option<u32>,
    checked_equipment: bool,
    last_meal: f32,
    primm_leg: usize,
    highway_leg: usize,
    novac_leg: usize,
    motel_leg: usize,
    boulder_leg: usize,
    freeside_leg: usize,
    cove_leg: usize,
    witness_room: Option<u32>,
    first_exit: Option<Vec3>,
    rescue_cell: Option<u32>,
    rescue_walk: Vec<Vec3>,
    suite_walk: gomorrah::SuiteWalk,
    office_walk: gomorrah::OfficeWalk,
    office: gomorrah::Office,
    penthouse_walk: takeover::PenthouseWalk,
    returning_to_town: bool,
    left_exit: bool,
    primm_approach: Option<Vec<(u32, Vec3)>>,
    last_terminal: Option<(u32, u32, usize)>,
    pub(super) goal: Option<(u32, i32, u32)>,
}

fn row(current: usize, wanted: usize, accept: i32) -> InputFrame {
    InputFrame::press(match current.cmp(&wanted) {
        std::cmp::Ordering::Less => CONTROLLER_BUTTON_DPAD_DOWN,
        std::cmp::Ordering::Greater => CONTROLLER_BUTTON_DPAD_UP,
        std::cmp::Ordering::Equal => accept,
    })
}

const AID_NORMAL_COOLDOWN: f32 = 8.0;
const AID_URGENT_COOLDOWN: f32 = 0.5;
const AID_EVAC_COOLDOWN: f32 = 0.25;

fn is_evacuating(v: &View<'_>, q: &QuestRecord) -> bool {
    let idx = objective(v, q).map_or(-1, |o| o.index);
    regulators::evacuating(v, q)
        || valley::evacuating(v, q, idx)
        || substation::run_to_panel(v, q)
        || dam::crossing(v, q)
}

fn aid_cooldown_ready(last_meal_remaining: f32, evacuating: bool, hp: f32, max_hp: f32) -> bool {
    let cooldown = if evacuating {
        AID_EVAC_COOLDOWN
    } else if hp < max_hp * 0.65 {
        AID_URGENT_COOLDOWN
    } else {
        AID_NORMAL_COOLDOWN
    };
    last_meal_remaining <= (AID_NORMAL_COOLDOWN - cooldown) + 1e-4
}

fn best_healing_aid(v: &View<'_>, evacuating: bool) -> Option<u32> {
    v.rpg
        .inventory
        .iter()
        .filter(|i| {
            i.count > 0
                && (!evacuating || !openbryo_world::rpg::is_engine_stimpak(v.esm, i.form_id))
                && v.esm
                    .alchs
                    .get(&i.form_id)
                    .is_some_and(|a| a.heal_hp > 0.0 && a.addiction_id.is_none())
        })
        .max_by(|a, b| {
            let ha = v.esm.alchs.get(&a.form_id).map_or(0.0, |x| x.heal_hp);
            let hb = v.esm.alchs.get(&b.form_id).map_or(0.0, |x| x.heal_hp);
            ha.total_cmp(&hb)
        })
        .map(|i| i.form_id)
}

fn clinic_sell_candidate(
    v: &View<'_>,
    session: &openbryo_world::gameplay::BarterSession,
    reserve: u32,
    usanagi_bag_needed: bool,
) -> Option<usize> {
    let merchant_caps = session.merchant_caps(v.rpg);
    if merchant_caps == 0 {
        return None;
    }
    let avail_budget = v.rpg.caps.saturating_sub(reserve);
    let needs_stimpak_caps = session.merchant_stock(v.rpg).iter().any(|item| {
        item.count > 0
            && (openbryo_world::rpg::is_engine_stimpak(v.esm, item.form_id)
                || (item.form_id == caesar::DOCTOR_BAG
                    && v.rpg.item_count(caesar::DOCTOR_BAG) == 0)
                || (item.form_id == restock::MED_X && v.rpg.item_count(restock::MED_X) < 2)
                || (item.form_id == restock::BUFFOUT && v.rpg.item_count(restock::BUFFOUT) < 1))
            && session.buy_price(v.esm, v.rpg, item.form_id) > avail_budget
    });
    if !needs_stimpak_caps {
        return None;
    }
    let equipped_dt = v
        .rpg
        .equipped_armor
        .and_then(|id| v.esm.armors.get(&id))
        .map(|a| a.dt)
        .unwrap_or(0.0);
    let stimpaks_owned: u32 = v
        .rpg
        .inventory
        .iter()
        .filter(|item| openbryo_world::rpg::is_engine_stimpak(v.esm, item.form_id))
        .map(|i| i.count)
        .sum();
    v.rpg
        .inventory
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let fid = item.form_id;
            if item.count == 0
                || v.rpg.is_quest_item(fid)
                || (v.rpg.equipped_weapon == Some(fid) && item.count <= 1)
                || (v.rpg.equipped_armor == Some(fid) && item.count <= 1)
            {
                return None;
            }
            let surplus = if let Some(alch) = v.esm.alchs.get(&fid) {
                let low = alch.edid.to_ascii_lowercase();
                (alch.heal_hp <= 0.0
                    && !openbryo_world::rpg::is_engine_stimpak(v.esm, fid)
                    && fid != restock::MED_X
                    && fid != restock::BUFFOUT
                    && fid != caesar::DOCTOR_BAG
                    && !low.contains("rad")
                    && !low.contains("radio"))
                    || (usanagi_bag_needed
                        && stimpaks_owned > 4
                        && openbryo_world::rpg::is_engine_stimpak(v.esm, fid))
            } else if let Some(armor) = v.esm.armors.get(&fid) {
                let low = armor.edid.to_ascii_lowercase();
                equipped_dt > 0.0
                    && armor.dt <= equipped_dt
                    && !low.contains("pipboy")
                    && !low.contains("rebreather")
            } else if let Some(weap) = v.esm.weapons.get(&fid) {
                // Sell unequipped weapons with no usable ammo (or spare melee weapons,
                // or extra firearms when carrying multiple ranged weapons) when raising
                // caps for clinic Stimpaks.
                let clip = v.rpg.ammo_in_clip.get(&fid).copied().unwrap_or_default();
                let spare = v
                    .rpg
                    .active_weapon_ammo_id(v.esm, fid)
                    .map_or(0, |ammo| v.rpg.item_count(ammo));
                if weap.is_melee() {
                    v.rpg.equipped_weapon.is_some()
                } else if weap.is_explosive() {
                    true
                } else {
                    clip.saturating_add(spare) == 0
                        || v.rpg.equipped_weapon.is_some_and(|eq| eq != fid)
                }
            } else if v.esm.ammos.contains_key(&fid) {
                let active_ammo = v
                    .rpg
                    .equipped_weapon
                    .and_then(|wid| v.rpg.active_weapon_ammo_id(v.esm, wid));
                active_ammo != Some(fid)
            } else if v.esm.miscs.contains_key(&fid) {
                // Keep Caps (0xF) and Bobby Pins (0xA).
                fid != 0x0000_000f && fid != 0x0000_000a
            } else {
                false
            };
            if !surplus {
                return None;
            }
            let price = session.sell_price(v.esm, v.rpg, fid);
            (price > 0 && price <= merchant_caps).then_some((i, price))
        })
        .max_by_key(|&(_, price)| price)
        .map(|(i, _)| i)
}

fn select_barter_aid(
    v: &View<'_>,
    session: &openbryo_world::gameplay::BarterSession,
    budget: u32,
    prefer_stimpaks: bool,
) -> Option<usize> {
    let stock = session.merchant_stock(v.rpg);
    if prefer_stimpaks {
        if v.rpg.item_count(caesar::DOCTOR_BAG) == 0 {
            if let Some(i) = stock.iter().enumerate().find_map(|(i, item)| {
                let price = session.buy_price(v.esm, v.rpg, item.form_id);
                (item.form_id == caesar::DOCTOR_BAG
                    && item.count > 0
                    && price > 0
                    && price <= budget)
                .then_some(i)
            }) {
                return Some(i);
            }
        }
        if let Some((i, _)) = stock
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let aid = v.esm.alchs.get(&item.form_id)?;
                let price = session.buy_price(v.esm, v.rpg, item.form_id);
                (item.count > 0
                    && price > 0
                    && price <= budget
                    && openbryo_world::rpg::is_engine_stimpak(v.esm, item.form_id))
                .then_some((i, aid.heal_hp / price as f32))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
        {
            return Some(i);
        }
        // Buy up to 2 Med-X / Buffout for Hoover Dam protection if affordable.
        if let Some(i) = stock.iter().enumerate().find_map(|(i, item)| {
            let wanted = (item.form_id == restock::MED_X || item.form_id == restock::BUFFOUT)
                && v.rpg.item_count(item.form_id) < 2;
            let price = session.buy_price(v.esm, v.rpg, item.form_id);
            (wanted && item.count > 0 && price > 0 && price <= budget).then_some(i)
        }) {
            return Some(i);
        }
        // Keep leftover caps for Stimpaks at the next doctor instead of spending
        // them on low-heal food/drinks.
        return None;
    }
    stock
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let food = v.esm.alchs.get(&item.form_id)?;
            let price = session.buy_price(v.esm, v.rpg, item.form_id);
            (food.heal_hp > 0. && item.count > 0 && price <= budget)
                .then_some((i, food.heal_hp / price.max(1) as f32))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

impl Pilot {
    pub(super) fn observe_omertas(&mut self, v: &View<'_>, frame: u64) -> Result<(), String> {
        self.office.observe(v, frame);
        republic::omertas::observe(v, frame, &mut self.house_investigation)
    }

    pub(super) fn decide(
        &mut self,
        plan: &Plan,
        proof: &Evidence,
        v: &View<'_>,
        dt: f32,
    ) -> Result<Option<InputFrame>, String> {
        if !proof.chapter {
            if let Some(world) = v.world.filter(|w| !w.scene.is_interior) {
                self.first_exit.get_or_insert(world.player.foot_pos);
            }
            // After all three wells, the authored alternative to starting the
            // campfire tutorial sends the player back to Trudy. Her greeting
            // completes the same VCG02 quest and opens the actual town scene.
            if plan.route.local() {
                if let Some(q) = v.esm.find_quest_by_edid("VCG02") {
                    if v.rpg.completed_objectives.contains(&(q.form_id, 60))
                        && !v.quest_done("VCG02")
                    {
                        if let AppOverlay::Dialogue(s) = v.overlay {
                            if !s.has_more_pages() {
                                if let Some(i) = s.choices.iter().position(|c| {
                                    v.esm
                                        .dialogue()
                                        .topics
                                        .get(&c.dial_id)
                                        .is_some_and(|t| t.edid == "VCG02GSSunnySmilesTopic007")
                                }) {
                                    return Ok(Some(row(s.selected, i, CONTROLLER_BUTTON_A)));
                                }
                            }
                        }
                        if active(v, q.form_id, 70) && matches!(v.overlay, AppOverlay::None) {
                            return self.world_input(v, q, dt);
                        }
                    }
                }
            }
            if let AppOverlay::CharGen(cg) = v.overlay {
                // The four main routes need Speech in Primm and Science at
                // the Strip. Spend the same forty points as a human player.
                if !plan.route.local()
                    && matches!(cg.hook_mode, Some(CharGenHookRequest::Special { .. }))
                {
                    let build = MAIN_BUILD;
                    let pad = if let Some(i) = (0..7).find(|&i| cg.special[i] > build[i]) {
                        row(cg.special_selected, i, CONTROLLER_BUTTON_DPAD_LEFT)
                    } else if let Some(i) = (0..7).find(|&i| cg.special[i] < build[i]) {
                        row(cg.special_selected, i, CONTROLLER_BUTTON_DPAD_RIGHT)
                    } else {
                        InputFrame::press(CONTROLLER_BUTTON_A)
                    };
                    return Ok(Some(pad));
                }
                if plan.route != Route::Powder
                    && matches!(cg.hook_mode, Some(CharGenHookRequest::TagSkills { .. }))
                {
                    let wanted = if plan.route == Route::Goodsprings {
                        [
                            Skill::Explosives.index(),
                            Skill::Barter.index(),
                            Skill::Speech.index(),
                        ]
                    } else {
                        [
                            Skill::Guns.index(),
                            Skill::Science.index(),
                            Skill::Speech.index(),
                        ]
                    };
                    let next = (0..Skill::COUNT)
                        .find(|i| cg.tag_skills[*i] && !wanted.contains(i))
                        .or_else(|| wanted.into_iter().find(|&i| !cg.tag_skills[i]));
                    return Ok(Some(
                        next.map_or(InputFrame::press(CONTROLLER_BUTTON_X), |i| {
                            row(cg.skill_selected, i, CONTROLLER_BUTTON_A)
                        }),
                    ));
                }
            }
            return Ok(None);
        }
        let Some(&id) = plan.quests.get(proof.index) else {
            return Ok(matches!(v.overlay, AppOverlay::None).then_some(InputFrame::default()));
        };
        let Some(w) = v.world else {
            return Err("No world after chapter".into());
        };
        if let Some(pad) = weather::prompt(v, &v.esm.quests[&id], self.goal)? {
            return Ok(Some(pad));
        }
        if let Some(pad) = valley::controls(v, &v.esm.quests[&id], self.goal)? {
            return Ok(Some(pad));
        }
        if let Some(pad) = self.control_room_input(v, &v.esm.quests[&id])? {
            return Ok(Some(pad));
        }
        if let AppOverlay::PipBoy(pb) = v.overlay {
            if let Some(pad) = self.returns.menu(v, pb) {
                return Ok(Some(pad));
            }
        }
        match v.overlay {
            AppOverlay::Dialogue(s)
                if ((!self.bought_supplies
                    && v.esm.quests[&id].edid == "VMQ01"
                    && (active(v, id, 34) || active(v, id, 30)))
                    || (!self.valley.clinic_stocked() && s.speaker_ref_id == valley::SCHULER)
                    || self.restock.bartering(s.speaker_ref_id)
                    || self.caesar.bartering(v, &v.esm.quests[&id], s.speaker_ref_id))
                    && !s.has_more_pages() =>
            {
                if let Some(i) = s.choices.iter().position(|c| {
                    c.is_barter_shortcut
                        || v.available_topic(s, c.dial_id)
                            && c.info_idx
                                .and_then(|index| v.esm.dialogue().infos.get(index))
                                .is_some_and(|info| {
                                    info.result_scripts
                                        .iter()
                                        .chain(&info.end_scripts)
                                        .any(|rs| {
                                            scda_calls_function(&rs.bytecode, FN_SHOW_BARTER_MENU)
                                        })
                                })
                }) {
                    return Ok(Some(row(s.selected, i, CONTROLLER_BUTTON_A)));
                }
                if s.speaker_ref_id == valley::SCHULER {
                    self.valley.finish_clinic();
                } else if s.speaker_ref_id == caesar::USANAGI {
                    if let Some(i) = s.choices.iter().position(|c| {
                        v.available_topic(s, c.dial_id)
                            && c.info_idx
                                .and_then(|index| v.esm.dialogue().infos.get(index))
                                .is_some_and(|info| info.form_id == caesar::USANAGI_STORE_INFO)
                    }) {
                        return Ok(Some(row(s.selected, i, CONTROLLER_BUTTON_A)));
                    }
                    self.caesar.finish_usanagi();
                    self.restock.finish_speaker(caesar::USANAGI);
                } else {
                    self.restock.finish_speaker(s.speaker_ref_id);
                }
                return conversation(v, plan, id, s).map(Some);
            }
            AppOverlay::Barter { session, .. } => {
                let at_usanagi = self.caesar.is_usanagi_base(session.merchant_base_id);
                let clinic = session.merchant_base_id == valley::SCHULER_BASE
                    || self.restock.is_doctor_base(session.merchant_base_id)
                    || at_usanagi;
                // Keep enough caps in reserve on Legion until a Doctor's Bag is
                // owned for Caesar's tumor surgery (`VMS35`).
                let legion_bag_reserve = if plan.route == Route::Legion
                    && !at_usanagi
                    && v.rpg.item_count(caesar::DOCTOR_BAG) == 0
                {
                    100
                } else {
                    0
                };
                let usanagi_bag_needed = at_usanagi
                    && v.rpg.item_count(caesar::DOCTOR_BAG) == 0
                    && session.merchant_stock(v.rpg).iter().any(|item| {
                        item.form_id == caesar::DOCTOR_BAG
                            && item.count > 0
                            && session.buy_price(v.esm, v.rpg, item.form_id) > v.rpg.caps
                    });
                if clinic {
                    if let Some(i) =
                        clinic_sell_candidate(v, session, legion_bag_reserve, usanagi_bag_needed)
                    {
                        if session.active_pane != openbryo_world::gameplay::BarterPane::Player {
                            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_DPAD_LEFT)));
                        }
                        if session.player_selected == i {
                            println!(
                                "[route] sell surplus {:08X} caps={}",
                                v.rpg.inventory[i].form_id, v.rpg.caps
                            );
                        }
                        return Ok(Some(row(session.player_selected, i, CONTROLLER_BUTTON_A)));
                    }
                    if session.active_pane != openbryo_world::gameplay::BarterPane::Merchant {
                        return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_DPAD_LEFT)));
                    }
                }
                let stock = session.merchant_stock(v.rpg);
                // Keep the King's school admission fee in reserve on the NCR run
                // until after Goodsprings, and keep a Doctor's Bag reserve on
                // Legion until acquired.
                let reserve = if legion_bag_reserve > 0 {
                    legion_bag_reserve
                } else if clinic || plan.route != Route::Ncr {
                    0
                } else {
                    kings::ADMISSION
                };
                let budget = v.rpg.caps.saturating_sub(reserve);
                if let Some(i) = select_barter_aid(v, session, budget, clinic) {
                    if session.merchant_selected == i {
                        println!(
                            "[route] buy aid {:08X} caps={}",
                            stock[i].form_id, v.rpg.caps
                        );
                    }
                    return Ok(Some(row(session.merchant_selected, i, CONTROLLER_BUTTON_A)));
                }
                let stimpaks: u32 = v
                    .rpg
                    .inventory
                    .iter()
                    .filter(|item| openbryo_world::rpg::is_engine_stimpak(v.esm, item.form_id))
                    .map(|i| i.count)
                    .sum();
                if session.merchant_base_id == valley::SCHULER_BASE {
                    self.valley.finish_clinic();
                    println!(
                        "[route] clinic supplies caps={} stimpaks={}",
                        v.rpg.caps, stimpaks
                    );
                } else if self.caesar.is_usanagi_base(session.merchant_base_id) {
                    self.caesar.finish_usanagi();
                    println!(
                        "[route] Usanagi supplies caps={} stimpaks={} doctor_bag={}",
                        v.rpg.caps,
                        stimpaks,
                        v.rpg.item_count(caesar::DOCTOR_BAG)
                    );
                } else if self.restock.is_doctor_base(session.merchant_base_id) {
                    self.restock.finish_base(session.merchant_base_id);
                    println!(
                        "[route] doctor restock {:08X} caps={} stimpaks={}",
                        session.merchant_base_id, v.rpg.caps, stimpaks
                    );
                } else {
                    self.bought_supplies = true;
                    println!("[route] supplies caps={} stimpaks={}", v.rpg.caps, stimpaks);
                }
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
            AppOverlay::Dialogue(s) => return conversation(v, plan, id, s).map(Some),
            AppOverlay::MessageBox(m) if !plan.route.local() => {
                let q = &v.esm.quests[&id];
                if let Some(pad) = dam::prompt(v, q, self.goal, m)? {
                    return Ok(Some(pad));
                }
                if let Some(pad) = caesar::prompt(v, q, m)? {
                    return Ok(Some(pad));
                }
                if let Some(pad) = substation::prompt(v, q, self.goal, m)? {
                    return Ok(Some(pad));
                }
                if let Some((_, _, rid)) = self.goal.filter(|(qid, _, _)| *qid == id) {
                    if matches!(
                        q.edid.as_str(),
                        "VMQHouse1"
                            | "VMQHouse3"
                            | "VMQHouse4"
                            | "VMQHouse5"
                            | "VMQHouse6"
                            | "VMQHouse7"
                            | "VMQHouse8"
                            | "VMQYesMan03"
                            | "VMQYesMan01"
                            | "VMQYesMan02"
                            | "VMQ02"
                            | "VMQ05"
                    ) {
                        if let Some(pad) = lucky38::prompt(v, rid, m)? {
                            return Ok(Some(pad));
                        }
                    }
                    if let Some(pad) = republic::grant::prompt(v, q, rid, m)? {
                        return Ok(Some(pad));
                    }
                    if let Some(pad) = gomorrah::prompt(v, q, rid, m)? {
                        return Ok(Some(pad));
                    }
                    if nellis::recruiting(v, q) {
                        if let Some(pad) =
                            nellis::prompt(v, rid, m).or_else(|| lake::prompt(v, rid, m))
                        {
                            return Ok(Some(pad));
                        }
                    }
                }
                return warning::prompt(v.esm, plan.route, proof.index, m);
            }
            AppOverlay::PipBoy(pb)
                if self.heal_item.is_some()
                    || self.equip_item.is_some()
                    || (pb.tab == crate::PipBoyTab::Items
                        && is_evacuating(v, &v.esm.quests[&id])
                        && v.rpg.hp < v.rpg.max_hp * 0.85
                        && best_healing_aid(v, true).is_some()) =>
            {
                if self.heal_item.is_none() && self.equip_item.is_none() {
                    if let Some(next) = best_healing_aid(v, true) {
                        self.heal_item = Some(next);
                        println!("[route] use aid {next:08X} hp={}", v.rpg.hp);
                    }
                }
                if pb.tab != crate::PipBoyTab::Items {
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_RIGHTSHOULDER)));
                }
                let items = crate::filtered_inventory_ids(v.esm, v.rpg, pb.item_cat_idx);
                let index = items
                    .iter()
                    .position(|id| Some(*id) == self.heal_item.or(self.equip_item))
                    .ok_or("Planned item disappeared from the Pip-Boy")?;
                if pb.item_selected == index {
                    if self.heal_item.take().is_some() {
                        self.last_meal = AID_NORMAL_COOLDOWN;
                    } else {
                        println!("[route] Pip-Boy equip {:08X} at row {index}", items[index]);
                        self.equip_item = None;
                    }
                }
                return Ok(Some(row(pb.item_selected, index, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::PipBoy(pb)
                if !plan.route.local()
                    && v.rpg.has_pending_level_up()
                    && (!is_evacuating(v, &v.esm.quests[&id])
                        || dam::crossing(v, &v.esm.quests[&id])) =>
            {
                let button = if pb.tab == crate::PipBoyTab::Stats {
                    CONTROLLER_BUTTON_A
                } else {
                    CONTROLLER_BUTTON_LEFTSHOULDER
                };
                return Ok(Some(InputFrame::press(button)));
            }
            AppOverlay::LevelUp(lu)
                if !plan.route.local() && lu.step == 0 && lu.points_remaining > 0 =>
            {
                // Earn Speech 40 in Primm and 45 for the hostage exchange.
                // Spend the negotiated reward on Science at the next level.
                let speech = if v
                    .esm
                    .find_quest_by_edid("VMS20")
                    .is_some_and(|q| active(v, q.form_id, 15))
                {
                    45
                } else {
                    40
                };
                let q = &v.esm.quests[&id];
                // Crocker's reward can be the last level before the
                // Lucky 38. Reserve the override skill on leaving him.
                let (science, medicine) = nellis::skill_targets(
                    &q.edid,
                    q.edid == "VMQ05" || takeover::prepare(v, q) || q.edid == "VMQ02",
                    recruiting(v, q),
                );
                let inspection = republic::grant::train(&q.edid, |i| active(v, id, i));
                let repair_target = if inspection || plan.route == Route::House {
                    50
                } else {
                    0
                };
                let mid_speech = if plan.route == Route::Legion {
                    55
                } else {
                    republic::MEETING_SPEECH + 2
                };
                let pre_science = if plan.route == Route::YesMan { 0 } else { 100 };
                let pre_med = if plan.route == Route::Legion { 75 } else { 0 };
                let pre_guns = if plan.route == Route::Legion { 50 } else { 0 };
                let post_med = if plan.route == Route::YesMan { 100 } else { 0 };
                for (skill, needed) in [
                    (Skill::Speech, speech),
                    (Skill::Science, science),
                    (Skill::Medicine, medicine),
                    // Gomorrah needs Speech 80 (keep a 2-point margin against minor
                    // debuffs); Legion skips Gomorrah and caps Science 100 for Hidden
                    // Valley self-destruct + Medicine 75 for Caesar's surgery (`VMS35`)
                    // + Guns 50 for Ranger Dobson before Speech 100 for Hoover Dam.
                    // Yes Man caps Speech 100 before Science 100 / Medicine 100 so
                    // level 10 clears Lanius and Oliver peacefully before Dam Stimpaks.
                    (Skill::Speech, mid_speech),
                    (Skill::Science, pre_science),
                    (Skill::Repair, repair_target),
                    (Skill::Medicine, pre_med),
                    (Skill::Guns, pre_guns),
                    (Skill::Speech, 100),
                    (Skill::Science, 100),
                    (Skill::Medicine, post_med),
                    (Skill::Guns, 100),
                ] {
                    let i = skill.index();
                    if lu.base_skills[i].saturating_add(lu.added_skills[i]) < needed {
                        return Ok(Some(row(
                            lu.skill_selected,
                            i,
                            CONTROLLER_BUTTON_DPAD_RIGHT,
                        )));
                    }
                }
                return Ok(None);
            }
            AppOverlay::LevelUp(lu) if !plan.route.local() && lu.step == 1 => {
                // Educated adds two skill points per level; Swift Learner builds
                // enough XP across all four factions to cap Speech 100 before Hoover Dam.
                let wish: &[&str] = if v.rpg.level <= 6 {
                    &["ConfirmedBachelor", "Educated", "SwiftLearner", "Toughness"]
                } else {
                    &["ConfirmedBachelor", "Educated", "Toughness"]
                };
                let next = wish
                    .iter()
                    .find_map(|edid| {
                        lu.esm_perks.iter().position(|row| {
                            v.esm
                                .perks
                                .get(&row.form_id)
                                .is_some_and(|p| p.edid.eq_ignore_ascii_case(edid))
                        })
                    })
                    .unwrap_or(0);
                if next == lu.perk_selected {
                    if let Some(p) = lu
                        .esm_perks
                        .get(next)
                        .and_then(|row| v.esm.perks.get(&row.form_id))
                    {
                        println!("[route] choosing offered perk {}", p.edid);
                    }
                }
                return Ok(Some(row(lu.perk_selected, next, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::Vats { session, .. } => {
                if session.executing {
                    return Ok(Some(InputFrame::default()));
                }
                let Some((_, _, rid)) = self.goal else {
                    return Err("Unsolicited targeting menu".into());
                };
                let selected = session.targets.iter().position(|&index| {
                    w.runtimes
                        .get(index)
                        .is_some_and(|rt| rt.form_id == rid && rt.hostile && rt.is_alive_active())
                });
                let ammo_shots = session.max_ammo_shots(v.esm, v.rpg).unwrap_or(u32::MAX);
                let button = if let Some(target) = selected {
                    if target != session.selected_target {
                        CONTROLLER_BUTTON_DPAD_RIGHT
                    } else if !session.queued.is_empty()
                        && (session.remaining_ap(v.rpg) < session.ap_cost_per_shot
                            || session.queued.len() >= 3
                            || session.queued.len() as u32 >= ammo_shots
                            || session.projected_damage_on_target(session.current_actor_idx())
                                >= w.runtimes[session.current_actor_idx()].hp)
                    {
                        CONTROLLER_BUTTON_X
                    } else {
                        let parts = session.part_stats_with_esm(
                            Some(v.esm),
                            w.player.eye_pos(),
                            &w.scene,
                            &w.runtimes,
                            v.rpg,
                        );
                        let (part, stat) = parts
                            .iter()
                            .enumerate()
                            .max_by_key(|(_, p)| (p.hit_chance as f32 * p.projected_damage) as i32)
                            .unwrap();
                        if stat.hit_chance == 0
                            || session.remaining_ap(v.rpg) < session.ap_cost_per_shot
                            || session.queued.len() as u32 >= ammo_shots
                        {
                            CONTROLLER_BUTTON_B
                        } else {
                            return Ok(Some(row(session.selected_part, part, CONTROLLER_BUTTON_A)));
                        }
                    }
                } else {
                    CONTROLLER_BUTTON_B
                };
                return Ok(Some(InputFrame::press(button)));
            }
            AppOverlay::Loot(loot) => {
                let (rid, items) = match loot.source {
                    LootSource::Actor(i) => {
                        let id = w.scene.actors[i].form_id;
                        (id, v.rpg.actor_loot.get(&id))
                    }
                    LootSource::Container(i) => {
                        let id = w.scene.containers[i].form_id;
                        (id, v.rpg.container_contents.get(&id))
                    }
                };
                if let Some(item) = republic::journal(rid).filter(|_| {
                    v.esm.quests[&id].edid == "VMQ05"
                        || (lucky38::investigating(v, id) && rid == republic::omertas::DESK)
                }) {
                    if !self.goal.is_some_and(|(_, _, target)| target == rid)
                        || loot.active_pane != 0
                        || v.rpg.item_count(item) != 0
                        || v.rpg.notes.contains(&item)
                    {
                        return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                    }
                    let journal = items
                        .and_then(|list| list.iter().position(|i| i.form_id == item && i.count > 0))
                        .ok_or_else(|| format!("Missing journal {item:08X} in {rid:08X}"))?;
                    if loot.selected == journal {
                        println!("[route] take journal from {rid:08X} row={journal}");
                    }
                    return Ok(Some(row(loot.selected, journal, CONTROLLER_BUTTON_A)));
                }
                let take = self.goal.is_some_and(|(_, _, target)| target == rid)
                    && loot.active_pane == 0
                    && items.is_some_and(|list| !list.is_empty());
                return Ok(Some(InputFrame::press(if take {
                    CONTROLLER_BUTTON_X
                } else {
                    CONTROLLER_BUTTON_B
                })));
            }
            AppOverlay::Terminal(term) if term.unlocked => {
                let page = v
                    .esm
                    .terminals
                    .get(&term.menu_id)
                    .ok_or_else(|| format!("Unknown page at {}", term.terminal_name))?;
                let entry = term.entry_indices.iter().position(|&index| {
                    page.items
                        .get(index)
                        .is_some_and(|m| !m.result_script.is_empty() || m.sub_menu_id.is_some())
                });
                let Some(entry) = entry else {
                    return Err(format!("No actionable entry at {}", term.terminal_name));
                };
                let key = (
                    term.terminal_ref_id,
                    term.menu_id,
                    term.entry_indices[entry],
                );
                if self.last_terminal == Some(key) {
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                }
                if term.selected_entry == entry {
                    self.last_terminal = Some(key);
                }
                return Ok(Some(row(term.selected_entry, entry, CONTROLLER_BUTTON_A)));
            }
            AppOverlay::Terminal(term) => {
                return Err(format!(
                    "Quest terminal {} requires access, Science {}/{}",
                    term.terminal_name, term.player_science, term.required_science
                ))
            }
            AppOverlay::None => {}
            _ => return Ok(None),
        }
        self.world_input(v, &v.esm.quests[&id], dt)
    }

    fn world_input(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        dt: f32,
    ) -> Result<Option<InputFrame>, String> {
        let Some(w) = v.world else {
            return Ok(None);
        };
        let id = q.form_id;
        self.delay -= dt;
        if self.delay > 0.0 || v.dialogue_camera || w.director.player_controls.movement_disabled {
            return Ok(Some(InputFrame::default()));
        }
        if let Some(pad) = self.office.input(v, &mut self.equip_item) {
            return Ok(Some(pad));
        }
        // Chet supplies armor after recruitment. Put it on before the raid
        // through the same inventory tab used for returned casino equipment.
        if q.edid == "VMS16"
            && v.rpg.completed_objectives.contains(&(id, 30))
            && !active(v, id, 70)
            && !w.director.player_controls.pipboy_disabled
        {
            let armor = 0x20423;
            if v.rpg.equipped_armor != Some(armor)
                && v.rpg.item_count(armor) > 0
                && v.esm.armors.get(&armor).is_some_and(|item| {
                    item.dt
                        * v.rpg
                            .gmst
                            .armor_condition_dt_mult(v.rpg.item_condition(armor))
                        > v.rpg.player_dt(v.esm)
                })
            {
                self.equip_item = Some(armor);
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
        }
        if (q.edid == "VMQHouse1" && self.demo.watching(v, id, dt)?)
            || (matches!(q.edid.as_str(), "VMQYesMan01" | "VMQYesMan02")
                && self.demo.independent(v, dt)?)
        {
            return Ok(Some(InputFrame::default()));
        }
        let recruiting = nellis::recruiting(v, q);
        if recruiting && self.nellis.listening(v, dt)? {
            return Ok(Some(InputFrame::default()));
        }
        if q.edid == "VMS29"
            && active(v, id, 70)
            && w.director.current_scene_line.as_ref().is_some_and(|line| {
                v.esm
                    .dialogue()
                    .topics
                    .get(&line.topic_id)
                    .is_some_and(|t| t.edid == "VMS29KingAndPacerArgue")
            })
        {
            // Stay out of the way until the King's and Pacer's SayToDone
            // chain finishes and the game actually changes the objective.
            return Ok(Some(InputFrame::default()));
        }
        // After the casino returns the weapons, select one from the ordinary
        // Items tab. Use the pistol or rifle with the most rounds available.
        if v.quest_done("VMQTops")
            && !self.checked_equipment
            && !w.scene.is_interior
            && w.world_edid == "TheStripWorldNew"
            && !w.director.player_controls.pipboy_disabled
        {
            self.checked_equipment = true;
            if v.rpg.equipped_weapon.is_none() {
                let choices: Vec<_> = v
                    .rpg
                    .inventory
                    .iter()
                    .filter_map(|item| {
                        let id = item.form_id;
                        let gun = v.esm.weapons.get(&id)?;
                        if gun.is_explosive() || gun.is_melee() || item.count == 0 {
                            return None;
                        }
                        let clip = v.rpg.ammo_in_clip.get(&id).copied().unwrap_or_default();
                        let spare = v
                            .rpg
                            .active_weapon_ammo_id(v.esm, id)
                            .map_or(0, |ammo| v.rpg.item_count(ammo));
                        Some((id, clip, spare))
                    })
                    .collect();
                println!("[route] returned weapons (id, loaded, reserve)={choices:?}");
                if let Some(&(id, _, _)) = choices
                    .iter()
                    .filter(|(_, clip, spare)| *clip > 0 || *spare > 0)
                    .max_by_key(|(_, clip, spare)| clip.saturating_add(*spare))
                {
                    self.equip_item = Some(id);
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                }
            }
        }
        // Approach hostile rooms from stealth. Return to a standing posture
        // for the deputy's dialogue once immediate threats are gone.
        let eye = w.player.eye_pos();
        let visible = |a: &openbryo_world::rpg::ActorRuntime| {
            let aabb = a.world_aabb;
            let mut aim = aabb.center();
            aim.z += (aabb.max.z - aabb.min.z) * 0.12;
            let ray = aim.sub(eye);
            let direction = ray.normalize_or_z();
            let reach = aabb
                .intersects_ray(eye, direction, ray.length())
                .unwrap_or(ray.length());
            w.scene
                .collider
                .raycast_distance(eye, direction, reach)
                .is_none()
        };
        // Record the actual inbound walk so the return route doesn't assume
        // that a parallel maintenance door is unlocked.
        if q.edid == "VMQ01" && active(v, id, 34) && w.scene.is_interior {
            if self.rescue_cell != w.scene.cell_form_id {
                self.rescue_cell = w.scene.cell_form_id;
                self.rescue_walk.clear();
            }
            let foot = w.player.foot_pos;
            if self.rescue_walk.last().is_none_or(|&p| dist(foot, p) > 24.) {
                if let Some(i) = self
                    .rescue_walk
                    .iter()
                    .rposition(|&p| dist(foot, p) < 22. && (p.z - foot.z).abs() < 32.)
                {
                    self.rescue_walk.truncate(i + 1);
                } else {
                    self.rescue_walk.push(foot);
                }
            }
        }
        let return_walk = q.edid == "VMQ01"
            && active(v, id, 40)
            && w.scene.is_interior
            && self.rescue_cell == w.scene.cell_form_id;
        // The hole in the suite wall is crossed by a low pipe. Approach
        // and leave the robot crouched, then stand up when clear of the pipe.
        let crawl = w.scene.is_interior
            && w.runtimes.iter().zip(&w.scene.actors).any(|(a, actor)| {
                actor.is_creature
                    && a.form_id == 0x0011_64fa
                    && a.is_alive_active()
                    && dist(a.pos, w.player.foot_pos) < 430.
            });
        let sneak = crawl
            || self.caesar.sneak_for_tools(v, q)
            || republic::looking_for_journal(v, q)
            || (lucky38::investigating(v, id) && republic::omertas::at_desk(v))
            || (q.edid == "VMQ01"
                && active(v, id, 34)
                && w.scene.is_interior
                && w.runtimes.iter().any(|a| {
                    a.hostile
                        && a.is_alive_active()
                        && dist(a.pos, w.player.foot_pos) < 1500.0
                        && (visible(a)
                            || !w.runtimes.iter().any(|rt| {
                                rt.is_alive_active()
                                    && !rt.hostile
                                    && dist(rt.pos, w.player.foot_pos) < crate::ACTOR_INTERACT_REACH
                            }))
                }));
        // A crouched interaction with a friendly NPC opens their pockets.
        // Leave the tutorial's sneak stance before approaching townspeople.
        if w.player.crouching != sneak && !w.director.player_controls.sneaking_disabled {
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_LEFTSTICK)));
        }
        self.vats_wait -= dt;
        let obj = objective(v, q);
        let fort_bound = travel::to_cove(v, q);
        let valley_bound = valley::travelling(v, q, obj.map_or(-1, |o| o.index));
        let travelling = !w.scene.is_interior
            && w.world_edid == "WastelandNV"
            && (fort_bound
                || valley_bound
                || recruiting
                || caesar::travelling(v, q)
                || self.restock.travelling(v, q, obj.map_or(-1, |o| o.index))
                || matches!(
                    (q.edid.as_str(), obj.map(|o| o.index)),
                    ("VMQ01", Some(40 | 50))
                        | ("VMQTops", Some(10))
                        | ("VMQYesMan02", Some(40))
                        | ("VMQ05", Some(20))
                ));
        // Once the reactor alarm sounds, head straight for the stairs.
        // Chasing the alarm reinforcements leaves the player exposed in the hall.
        let evacuating = is_evacuating(v, q);
        // Equip NCR Trooper Armor during Arizona Killer so Hoover Dam stays non-hostile.
        let wearing_ncr_disguise = caesar::needs_ncr_disguise(v, q);
        if wearing_ncr_disguise
            && v.rpg.equipped_armor != Some(caesar::NCR_TROOPER_ARMOR)
            && !w.director.player_controls.pipboy_disabled
        {
            self.equip_item = Some(caesar::NCR_TROOPER_ARMOR);
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
        }
        // Equip or upgrade to the best non-disguise protective armor (e.g. after
        // Hidden Valley's strip locker returns gear or after looting Combat Armor).
        if !evacuating && !wearing_ncr_disguise && !w.director.player_controls.pipboy_disabled {
            let current_dt = v
                .rpg
                .equipped_armor
                .and_then(|id| {
                    let armor = v.esm.armors.get(&id)?;
                    Some(
                        armor.dt
                            * v.rpg
                                .gmst
                                .armor_condition_dt_mult(v.rpg.item_condition(id)),
                    )
                })
                .unwrap_or(0.0);
            let best_armor = v
                .rpg
                .inventory
                .iter()
                .filter(|item| item.count > 0)
                .filter_map(|item| {
                    if openbryo_world::stage2::resolve_armor_disguise(v.esm, item.form_id).is_some()
                    {
                        return None;
                    }
                    let armor = v.esm.armors.get(&item.form_id)?;
                    let eff_dt = armor.dt
                        * v.rpg
                            .gmst
                            .armor_condition_dt_mult(v.rpg.item_condition(item.form_id));
                    (eff_dt > 0.0).then_some((item.form_id, eff_dt))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            let wearing_disguise = v
                .rpg
                .equipped_armor
                .is_some_and(|cur| openbryo_world::stage2::resolve_armor_disguise(v.esm, cur).is_some());
            if let Some((armor_id, eff_dt)) = best_armor {
                if v.rpg.equipped_armor != Some(armor_id)
                    && (v.rpg.equipped_armor.is_none()
                        || wearing_disguise
                        || eff_dt > current_dt + 2.0)
                {
                    self.equip_item = Some(armor_id);
                    return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
                }
            }
        }
        let in_vault_regulators = regulators::in_vault(v, q);
        if dam::crossing(v, q) && !w.director.player_controls.pipboy_disabled {
            let battle_chem = if v.rpg.item_count(restock::MED_X) > 0
                && v.rpg.player_dr(v.esm) < 1.0
            {
                Some(restock::MED_X)
            } else if v.rpg.item_count(restock::BUFFOUT) > 0
                && v.rpg.cached_stat_mods.max_hp_bonus < 1.0
            {
                Some(restock::BUFFOUT)
            } else {
                None
            };
            if let Some(chem) = battle_chem {
                self.heal_item = Some(chem);
                println!(
                    "[route] battle chem {chem:08X} hp={:.0}/{:.0} dr={:.0} dt={:.1}",
                    v.rpg.hp,
                    v.rpg.max_hp,
                    v.rpg.player_dr(v.esm),
                    v.rpg.player_dt(v.esm)
                );
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
        }
        if evacuating || in_vault_regulators {
            let stim_thresh = if dam::east_dam(v, q) && !w.scene.is_interior {
                if q.edid == "VHDLegionBattle" {
                    0.68
                } else {
                    0.78
                }
            } else {
                0.45
            };
            if let Some(pad) = self.combat.emergency_stimpak(v, dt, stim_thresh) {
                return Ok(Some(pad));
            }
        }
        self.last_meal = (self.last_meal - dt).max(0.0);
        let has_stimpak = v.rpg.inventory.iter().any(|i| {
            i.count > 0 && openbryo_world::rpg::is_engine_stimpak(v.esm, i.form_id)
        });
        let urgent_aid = v.rpg.hp < v.rpg.max_hp * 0.65;
        let food_threshold = 0.75;
        if ((travelling || evacuating || in_vault_regulators || q.edid == "VMQTops")
            || (urgent_aid && !has_stimpak))
            && v.rpg.hp < v.rpg.max_hp * food_threshold
            && aid_cooldown_ready(self.last_meal, evacuating, v.rpg.hp, v.rpg.max_hp)
            && !w.director.player_controls.pipboy_disabled
        {
            if let Some(item_id) = best_healing_aid(v, evacuating) {
                self.heal_item = Some(item_id);
                println!("[route] use aid {item_id:08X} hp={}", v.rpg.hp);
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
            }
        }
        let approach_security = takeover::run_to_controls(v, q);
        let crossfire = kings::crossfire(v, q);
        let threat = w
            .runtimes
            .iter()
            .filter(|a| {
                !evacuating
                    && !regulators::ignore_threat(v, q, dist(a.pos, w.player.foot_pos))
                    && !approach_security
                    && !crossfire
                    && (a.hostile || self.office.assailant(v, a.form_id))
                    && a.is_alive_active()
                    && (!travelling
                        || (self.highway_leg >= 3
                            && visible(a)
                            && dist(a.pos, w.player.foot_pos)
                                < if super::super::combat::has_ranged_ammo(v) {
                                    850.0
                                } else {
                                    240.0
                                }))
                    && dist(a.pos, w.player.foot_pos) < if sneak { 1500. } else { 1000. }
                    && (!(sneak || return_walk) || visible(a))
            })
            .min_by(|a, b| {
                dist(a.pos, w.player.foot_pos).total_cmp(&dist(b.pos, w.player.foot_pos))
            })
            .map(|rt| (rt.form_id, Goal::Shoot(rt.world_aabb.center())));
        if !v.rpg.has_pending_level_up() {
            self.level_menu_attempts = 0;
        }
        if ((q.edid == "VMQ01" && w.scene.is_interior)
            || fort_bound
            || (takeover::prepare(v, q) && w.world_edid == "TheStripWorldNew")
            || recruiting
            || valley::train(&q.edid, recruiting, |i| active(v, id, i))
            || caesar::train(v, q)
            || republic::grant::train(&q.edid, |i| active(v, id, i))
            || (q.edid == "VMQYesMan02" && active(v, id, 102))
            || matches!(
                q.edid.as_str(),
                "VMQTops"
                    | "VMS23"
                    | "VMS29"
                    | "VMQYesMan03"
                    | "VMQHouse7"
                    | "VMQ05"
                    | "vHDBattleController"
                    | "VHDHouseBattle"
                    | "VHDIndependentBattle"
                    | "VHDLegionBattle"
            ))
            && threat.is_none()
            && (!is_evacuating(v, q) || dam::crossing(v, q))
            && v.rpg.has_pending_level_up()
            && !w.director.player_controls.pipboy_disabled
        {
            if self.level_menu_attempts > 6 {
                return Err("Could not assign earned skill points via Pip-Boy".into());
            }
            self.level_menu_attempts += 1;
            println!(
                "[route] Pip-Boy level {} points={} speech={} science={} repair={}",
                v.rpg.level,
                v.rpg.pending_skill_points,
                v.rpg.skill(Skill::Speech),
                v.rpg.skill(Skill::Science),
                v.rpg.skill(Skill::Repair)
            );
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_B)));
        }
        // A tap reloads first if necessary, then holsters on release.
        if threat.is_none() && republic::grant::holster(v, q) {
            self.delay = 0.65;
            return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_X)));
        }
        let candidate = match threat {
            Some(t) => Some(t),
            None => self.travel(v, q, obj)?,
        };
        let Some((rid, goal)) = candidate else {
            self.waiting += dt;
            if self.waiting > 30.0 {
                return Err(format!(
                    "No reachable {} objective stage={} QOBJ={:?} QSTA={:?}",
                    q.edid,
                    v.rpg.quest_stage(id),
                    obj.map(|o| o.index),
                    obj.map(|o| &o.target_refs)
                ));
            }
            return Ok(Some(InputFrame::default()));
        };
        let rid = gomorrah::owner(v, goal).unwrap_or(rid);
        let key = (id, obj.map_or(-1, |o| o.index), rid);
        if matches!(goal, Goal::Reach(pos) if dist(w.player.foot_pos, pos) < 25.0) {
            let watching =
                republic::grant::watching_arrival(v, q, rid) || caesar::watching_speech(v, q);
            if !(watching && w.director.current_scene_line.is_some()) {
                self.waiting += dt;
            }
            let wait_limit = if watching { 300.0 } else { 30.0 };
            if self.waiting > wait_limit {
                return Err(format!("Reached {} QOBJ={} marker {rid:08X} without an interaction or quest transition", q.edid,key.1));
            }
        } else {
            self.waiting = 0.;
        }
        if self.goal != Some(key) {
            println!("[route] {} QOBJ={} QSTA={rid:08X} {goal:?}", q.edid, key.1);
            self.goal = Some(key);
            self.waiting = 0.;
            self.last_terminal = None;
            self.attempts.clear();
        }
        self.nav.enable_detours();
        if let Some(steps) = self.penthouse_walk.return_steps(v, q, rid, goal) {
            println!(
                "[route] retrace {} observed penthouse points to lift {rid:08X}",
                steps.len()
            );
            self.nav.retrace(steps);
        }
        if let Some(steps) = self.suite_walk.return_steps(v, rid, goal) {
            println!(
                "[route] retrace {} observed suite points to lift {rid:08X}",
                steps.len()
            );
            self.nav.retrace(steps);
        }
        if let Some(steps) = self.office_walk.return_steps(v, q, goal) {
            println!(
                "[route] retrace {} observed office steps towards {goal:?}",
                steps.len()
            );
            self.nav.retrace(steps);
        }
        if return_walk && matches!(goal, Goal::Door(_)) && !self.rescue_walk.is_empty() {
            println!(
                "[route] retrace {} observed points to exit",
                self.rescue_walk.len()
            );
            self.nav.retrace(std::mem::take(&mut self.rescue_walk));
        }
        let lake_input = if recruiting && threat.is_none() {
            self.nellis
                .lake
                .controls(v, rid, goal, dt, &mut self.equip_item)?
        } else {
            None
        };
        if fort_bound
            && travelling
            && threat.is_none()
            && self.cove_leg == 0
            && rid == travel::HIGHWAYMAN
        {
            // A previous visit on the Novac road is required by both the
            // controller and replay. Walk if the Data action is unavailable.
            if let Some(pad) = self.returns.request(v, rid) {
                return Ok(Some(pad));
            }
        }
        if threat.is_none() && lake_input.is_none() {
            let restock_idx = obj.map_or(-1, |o| o.index);
            let marker = if self.restock.is_active(v, q, restock_idx) {
                self.restock.fast_travel_marker(v, q, restock_idx)
            } else if let Some(m) = self.caesar.fast_travel_marker(v, q) {
                Some(m)
            } else {
                match (q.edid.as_str(), obj.map(|o| o.index), rid) {
                    _ if debrief::gate(v, q) => Some(debrief::STRIP_GATE),
                (_, _, valley::SPRING) if valley_bound && !self.valley.on_bend(rid) => Some(rid),
                ("VMQHouse7", Some(76), substation::TRADING_POST)
                | ("VMQYesMan03", Some(77 | 80), substation::TRADING_POST)
                    if !self.substation.bend(rid) =>
                {
                    Some(rid)
                }
                ("VMQ02", Some(15 | 25 | 55 | 60 | 75), _)
                    if !w.scene.is_interior
                        && matches!(
                            w.world_edid.as_str(),
                            "TheStripWorldNew"
                                | "FreesideWorld"
                                | "FreesideNorthWorld"
                                | "WastelandNV"
                        ) =>
                {
                    Some(takeover::FORT)
                }
                ("VMQ02", Some(40 | 41), _) if travel::arrived_at_fort(v) => {
                    Some(debrief::STRIP_GATE)
                }
                ("VMQ02", Some(20), _)
                    if recruiting
                        && !w.scene.is_interior
                        && w.world_edid == "WastelandNV"
                        && travel::arrived_at_fort(v)
                        && v.stage("VMS15") < 20 =>
                {
                    Some(0x13a66a)
                }
                ("VMQYesMan02", Some(102), _)
                    if !w.scene.is_interior
                        && w.world_edid == "WastelandNV"
                        && valley::free_to_report(v) =>
                {
                    Some(debrief::STRIP_GATE)
                }
                _ if republic::grant::outbound(v, q) => republic::return_marker(v, rid, goal),
                ("VMQ05", _, _) => republic::return_marker(v, rid, goal),
                (_, _, lake::REST_STOP) if recruiting => Some(rid),
                (_, _, lake::FRONT_ROAD) if recruiting && v.stage("VMS15") >= 40 => Some(rid),
                // The Strip's north gate marker is in Freeside. Walk the
                // actual gate and the southbound Strip doors from there.
                ("VMS23", Some(30), _)
                | ("VMQHouse3", Some(45), _)
                | ("VMQHouse5", Some(64), _)
                | ("VMQHouse6", Some(71 | 72), _)
                | ("VMQHouse7", Some(78), _)
                | ("VMS29", Some(70), _)
                | ("VMQYesMan02", Some(22 | 42 | 62 | 84), _)
                | ("VMQYesMan03", Some(90), _)
                    if !w.scene.is_interior && w.world_edid == "WastelandNV" =>
                {
                    Some(0x0015_ec3f)
                }
                _ => None,
                }
            };
            if let Some(pad) = marker.and_then(|m| self.returns.request(v, m)) {
                return Ok(Some(pad));
            }
        }
        let mut pad = match (lake_input, goal) {
            (Some(pad), _) => pad,
            (None, Goal::Shoot(point)) if threat.is_none() => {
                match regulators::aim(v, rid, point, dt) {
                    Some(pad) => pad,
                    None => self.nav.approach(v, goal, dt)?,
                }
            }
            (None, Goal::Reach(point))
                if (fort_bound && travelling && travel::canyon_bend(self.cove_leg))
                    || (valley_bound && self.valley.on_bend(rid))
                    || self.substation.bend(rid)
                    || ultra_luxe::bend(rid)
                    || takeover::security_bend(rid)
                    || fort::on_trail(rid)
                    || republic::on_road(q, rid) =>
            {
                self.nav.follow_bend(v, point, dt)?
            }
            _ => self.nav.approach(v, goal, dt)?,
        };
        if matches!(goal, Goal::Shoot(_)) {
            // Town raids and street ambushes can exhaust the player in a few
            // seconds. Spend earned AP only for an offered, viable shot.
            let in_ranger_bunker = w.scene.cell_form_id == Some(0x000e_508b);
            let under_fire = (fort_bound
                || recruiting
                || matches!(
                    q.edid.as_str(),
                    "VMS16" | "VMS16b" | "VMQTops" | "VMS23" | "VMQ02"
                ))
                && (in_ranger_bunker || v.rpg.hp < v.rpg.max_hp * 0.8)
                && v.rpg
                    .equipped_weapon_ammo_status(v.esm)
                    .is_some_and(|(_, clip, _, _)| clip > 0);
            if ((q.edid == "VMQ01" && self.primm_leg > 0) || under_fire)
                && self.vats_wait <= 0.0
                && v.rpg.ap >= openbryo_world::gameplay::weapon_vats_ap_cost(v.esm, v.rpg)
                && !v.rpg.weapon_holstered
                && pad.lt > 0.35
                && w.runtimes.iter().zip(&w.scene.actors).any(|(a, actor)| {
                    a.form_id == rid
                        && (fort_bound || !actor.is_creature)
                        && a.hostile
                        && dist(a.pos, w.player.foot_pos) < 980.0
                })
            {
                self.vats_wait = 3.0;
                return Ok(Some(InputFrame::press(CONTROLLER_BUTTON_RIGHTSHOULDER)));
            }
            let melee_target = threat.map(|(id, _)| id).or_else(|| {
                w.runtimes
                    .iter()
                    .any(|a| a.form_id == rid && a.is_alive_active())
                    .then_some(rid)
            });
            pad = self.combat.engage(v, pad, dt, melee_target)?;
        }
        if (travelling || evacuating || approach_security)
            && pad.ly < -0.65
            && w.player.grounded
            && pad.buttons == 0
            && (evacuating
                || approach_security
                || w.runtimes.iter().any(|a| {
                    a.hostile && a.is_alive_active() && dist(a.pos, w.player.foot_pos) < 1550.
                }))
        {
            pad.buttons |= 1 << CONTROLLER_BUTTON_LEFTSHOULDER;
        }
        if pad.held(CONTROLLER_BUTTON_A) {
            self.delay = 0.65;
            if let Some(blocked) = self.blocked_interaction(rid, goal) {
                return Err(format!(
                    "No progress at {} QOBJ={} QSTA={rid:08X} {goal:?} interaction={blocked:08X}",
                    q.edid, key.1
                ));
            }
        }
        Ok(Some(pad))
    }

    // One objective can traverse several distinct room doors. Bound each
    // pressed reference independently, even when two blocked doors alternate.
    // XTEL travel can retain the same QSTA through many cells.
    fn blocked_interaction(&mut self, rid: u32, goal: Goal) -> Option<u32> {
        let actual = self.nav.intermediate_door.take().or_else(|| {
            (!matches!(goal, Goal::Door(_)) || lucky38::lift_door(rid) || gomorrah::lift_door(rid))
                .then_some(rid)
        })?;
        let attempts = self.attempts.entry(actual).or_default();
        *attempts += 1;
        (*attempts > 4).then_some(actual)
    }
}

#[test]
fn opening_room_doors_does_not_consume_console_attempts() {
    let mut pilot = Pilot::default();
    let console = 0x12a410;
    let goal = Goal::Activator(0);
    for door in [0x12a92f, 0x12af4c, 0x133d75, 0x12a92e] {
        pilot.nav.intermediate_door = Some(door);
        assert_eq!(pilot.blocked_interaction(console, goal), None);
    }
    for _ in 0..4 {
        assert_eq!(pilot.blocked_interaction(console, goal), None);
    }
    assert_eq!(pilot.blocked_interaction(console, goal), Some(console));
}

#[test]
fn a_scripted_lift_must_respond_even_when_it_also_has_a_portal() {
    let mut pilot = Pilot::default();
    for _ in 0..4 {
        assert_eq!(
            pilot.blocked_interaction(lucky38::CASINO_LIFT, Goal::Door(1)),
            None
        );
    }
    assert_eq!(
        pilot.blocked_interaction(lucky38::CASINO_LIFT, Goal::Door(1)),
        Some(lucky38::CASINO_LIFT)
    );
    for door in [0x10d6ac, 0x10d6ae, 0x10da76, 0x10ddb4] {
        for _ in 0..4 {
            assert_eq!(pilot.blocked_interaction(door, Goal::Door(1)), None);
        }
        assert_eq!(pilot.blocked_interaction(door, Goal::Door(1)), Some(door));
    }
    for _ in 0..8 {
        assert_eq!(pilot.blocked_interaction(0x10ecd7, Goal::Door(1)), None);
    }
    assert_eq!(pilot.blocked_interaction(51, Goal::Door(1)), None);
}

#[test]
fn alternating_room_doors_keep_their_individual_limits() {
    let mut pilot = Pilot::default();
    for _ in 0..4 {
        for door in [12, 34] {
            pilot.nav.intermediate_door = Some(door);
            assert_eq!(pilot.blocked_interaction(56, Goal::Door(0)), None);
            assert_eq!(pilot.blocked_interaction(56, Goal::Door(0)), None);
        }
    }
    pilot.nav.intermediate_door = Some(12);
    assert_eq!(pilot.blocked_interaction(56, Goal::Door(0)), Some(12));
}

#[cfg(test)]
pub(super) fn check_route_metadata(esm: &crate::EsmIndex) {
    use dialogue::effects;
    use openbryo_world::{
        portal::{CellPortalGraph, PortalNode},
        script::{FN_SET_OBJECTIVE_COMPLETED, FN_SET_STAGE},
    };
    use std::collections::BTreeSet;

    // Verify that the policy can recognize real result records, including
    // cross-quest freeform dialogue and reference-prefixed statements.
    let qid = esm.find_quest_by_edid("VMS16").unwrap().form_id;
    let mut recruits = BTreeSet::new();
    let mut stages = BTreeSet::new();
    for info in &esm.dialogue().infos {
        if esm
            .dialogue()
            .topics
            .get(&info.dial_id)
            .is_some_and(|t| t.edid.to_ascii_lowercase().contains("debug"))
        {
            continue;
        }
        for result in info.result_scripts.iter().chain(&info.end_scripts) {
            effects(result, |op, id, number| {
                if let Some(n) = number.filter(|_| id == qid) {
                    match op {
                        FN_SET_OBJECTIVE_COMPLETED => {
                            recruits.insert(n);
                        }
                        FN_SET_STAGE => {
                            stages.insert(n);
                        }
                        _ => {}
                    }
                }
            });
        }
    }
    for index in [20, 30, 40, 45] {
        assert!(recruits.contains(&index), "No recruit INFO for {index}");
    }
    for stage in [5, 10, 50, 60, 65, 70] {
        assert!(stages.contains(&stage), "No stage INFO for {stage}");
    }

    // The Novac perk gates an opener, while the follow-up contains the
    // result. This verifies the plan against the actual records, without
    // granting the perk or selecting anything in a live dialogue session.
    for rid in travel::MOTEL {
        assert!(
            esm.persistent_positions.contains_key(&rid),
            "Missing caravan route marker {rid:08X}"
        );
    }
    for rid in travel::BOULDER.into_iter().chain(travel::FREESIDE) {
        assert!(
            esm.find_map_marker_by_id(rid).is_some(),
            "Missing highway map marker {rid:08X}"
        );
    }
    let perk = esm.find_perk_by_edid("ConfirmedBachelor").unwrap();
    assert!(perk.is_playable && !perk.is_hidden && perk.min_level == 2);
    let main = esm.find_quest_by_edid("VMQ01").unwrap();
    let dialogue = esm.dialogue();
    assert!(
        dialogue.infos.iter().any(|opener| {
            opener.conditions.iter().any(|c| {
                c.func_id == openbryo_formats::esm::CTDA_HAS_PERK
                    && c.param1 == perk.form_id
                    && c.run_on == 1
            }) && opener.follow_up_infos.iter().any(|next| {
                let Some(reply) = dialogue.infos.iter().find(|i| i.form_id == *next) else {
                    return false;
                };
                let mut found = false;
                for result in reply.result_scripts.iter().chain(&reply.end_scripts) {
                    effects(result, |op, id, number| {
                        found |= op == FN_SET_STAGE && id == main.form_id && number == Some(50);
                    });
                }
                found
            })
        }),
        "Missing Novac perk-gated follow-up to Boulder City"
    );

    // Check that the thresholds are attainable from the same SPECIAL and
    // tag choices, including the next level after negotiating in Boulder City.
    let rules = openbryo_world::layer3::GmstRules::from_esm(esm);
    assert_eq!(MAIN_BUILD.iter().sum::<u8>(), 40);
    let tagged =
        |skill| openbryo_world::rpg::compute_base_skill(MAIN_BUILD, skill) + rules.tag_skill_bonus;
    let budget = rules.level_up_skill_base + u32::from(MAIN_BUILD[4]) / 2;
    let cost = |speech: u8, science: u8| {
        u32::from(speech.saturating_sub(tagged(Skill::Speech)))
            + u32::from(science.saturating_sub(tagged(Skill::Science)))
    };
    assert!(cost(40, 0) <= budget);
    assert!(cost(45, 0) <= 3 * budget);
    assert!(cost(50, 80) <= 4 * budget);
    assert!(dialogue.infos.iter().any(|i| {
        dialogue
            .topics
            .get(&i.dial_id)
            .is_some_and(|t| t.edid == GREETER_TOPIC)
            && i.conditions.iter().any(|c| {
                c.func_id == openbryo_formats::esm::CTDA_GET_ACTOR_VALUE
                    && c.param1 == Skill::Science.av_index()
                    && c.comp_val == 80.0
            })
            && i.result_scripts.iter().chain(&i.end_scripts).any(|script| {
                script.refs.contains(&travel::STRIP_GATE)
                    && scda_calls_function(&script.bytecode, openbryo_world::script::FN_UNLOCK)
            })
    }));

    // Static reachability only. Walking those hops, locks and all, is checked
    // separately in the continuous integration tests.
    dialogue::check_persuasion(esm);
    lucky38::check(esm);
    gomorrah::check(esm);
    takeover::check(esm);
    debrief::check(esm);
    fort::check(esm);
    nellis::check(esm);
    lake::check(esm);
    kings::check(esm);
    republic::check(esm);
    warning::check(esm);
    travel::check_strip_gates(esm);
    regulators::check(esm);
    weather::check(esm);
    valley::check(esm);
    substation::check(esm);
    dam::check(esm);
    caesar::check(esm);
    restock::check(esm);
    side_bets::check(esm);
    ultra_luxe::check(esm);
    let graph = CellPortalGraph::from_esm(esm);
    let mut from = PortalNode::Worldspace(esm.default_world().unwrap().form_id);
    for (name, indices) in [
        ("VMS16", &[5, 10, 20, 30, 40, 45, 50, 65][..]),
        ("VMS16b", &[20, 10, 15][..]),
        ("VMQ01", &[30, 34, 45, 60][..]),
        ("VMS20", &[15, 70][..]),
        ("VMQTops", &[10][..]),
    ] {
        let q = esm.find_quest_by_edid(name).unwrap();
        for &index in indices {
            let o = q.objectives.iter().find(|o| o.index == index).unwrap();
            let to = o
                .target_refs
                .iter()
                .find_map(|id| {
                    esm.persistent_actors
                        .get(id)
                        .and_then(|a| PortalNode::from_owner(esm, a.home_owner))
                })
                .unwrap_or_else(|| panic!("Missing {name} actor QSTA {index}"));
            let path = graph
                .find_portal_path_nodes(from, to, None, None)
                .unwrap_or_else(|| {
                    panic!("No XTEL path for {name} QOBJ {index} from {from:?} to {to:?}")
                });
            assert!(path
                .iter()
                .all(|hop| hop.door_ref_id != 0 && hop.dest_door_ref_id != 0));
            from = to;
        }
    }
}

#[test]
fn aid_cooldown_reopens_early_during_evacuation_or_emergency() {
    // Immediately after eating (last_meal = 8.0), short burst protection holds.
    assert!(!aid_cooldown_ready(7.9, true, 170.0, 300.0));
    assert!(!aid_cooldown_ready(7.8, false, 170.0, 300.0));
    // During evacuation, 0.25s elapsed reopens healing even above 65% HP.
    assert!(aid_cooldown_ready(7.7, true, 224.0, 310.0));
    // Outside evacuation, 0.6s elapsed waits the full 8s above 65% HP,
    // but immediately reopens when HP drops below 65%.
    assert!(!aid_cooldown_ready(7.4, false, 224.0, 310.0));
    assert!(aid_cooldown_ready(7.4, false, 170.0, 300.0));
    assert!(aid_cooldown_ready(0.0, false, 224.0, 310.0));
}
