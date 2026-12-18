//! Real Data-Driven Mojave World Map (`WastelandNV` `MapMarker` `REFR`s), proximity discovery
//! (+10 XP), active quest objective marker highlighting, and Fast Travel validation.

use openbryo_formats::esm::{EsmIndex, MapMarkerRecord};
use openbryo_formats::math::Vec3;

use crate::rpg::RpgState;
use crate::terrain::CELL_SIZE;

/// Bethesda distance threshold (`~31 m`, 2200 units) for automatic exterior MapMarker discovery.
pub const PROXIMITY_DISCOVERY_RADIUS: f32 = 2200.0;
/// Authentic Fallout: New Vegas XP awarded upon discovering a new Wasteland location.
pub const LOCATION_DISCOVERY_XP: u32 = 10;
/// Bethesda world units per approximate meter (`~70u/m`).
pub const UNITS_PER_METER: f32 = 70.0;

/// Canonical `TNAM` marker icon category from `FalloutNV.esm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MapMarkerCategory {
    None = 0,
    City = 1,
    Settlement = 2,
    Encampment = 3,
    NaturalLandmark = 4,
    Cave = 5,
    Factory = 6,
    Monument = 7,
    Military = 8,
    Office = 9,
    TownRuins = 10,
    UrbanRuins = 11,
    SewerRuins = 12,
    Metro = 13,
    Vault = 14,
}

impl MapMarkerCategory {
    pub fn from_tnam(tnam: u16) -> Self {
        match tnam {
            1 => Self::City,
            2 => Self::Settlement,
            3 => Self::Encampment,
            4 => Self::NaturalLandmark,
            5 => Self::Cave,
            6 => Self::Factory,
            7 => Self::Monument,
            8 => Self::Military,
            9 => Self::Office,
            10 => Self::TownRuins,
            11 => Self::UrbanRuins,
            12 => Self::SewerRuins,
            13 => Self::Metro,
            14 => Self::Vault,
            _ => Self::None,
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::City => "City",
            Self::Settlement => "Settlement",
            Self::Encampment => "Encampment",
            Self::NaturalLandmark => "Landmark",
            Self::Cave => "Cave",
            Self::Factory => "Factory",
            Self::Monument => "Monument",
            Self::Military => "Military",
            Self::Office => "Office",
            Self::TownRuins => "Town Ruins",
            Self::UrbanRuins => "Urban Ruins",
            Self::SewerRuins => "Sewer Ruins",
            Self::Metro => "Metro",
            Self::Vault => "Vault",
            Self::None => "Location",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::City => "城镇",
            Self::Settlement => "定居点",
            Self::Encampment => "营地",
            Self::NaturalLandmark => "地标",
            Self::Cave => "洞穴",
            Self::Factory => "工厂",
            Self::Monument => "纪念碑",
            Self::Military => "军事设施",
            Self::Office => "办公设施",
            Self::TownRuins => "废墟城镇",
            Self::UrbanRuins => "城市废墟",
            Self::SewerRuins => "下水道",
            Self::Metro => "地铁",
            Self::Vault => "避难所",
            Self::None => "地点",
        }
    }
}

/// One resolved Mojave World Map marker entry for Pip-Boy Tab 4 World Map rendering & selection.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldMapMarkerEntry {
    pub form_id: u32,
    pub edid: String,
    pub name: String,
    pub world_edid: String,
    pub pos: [f32; 3],
    pub rot_z: f32,
    pub grid: (i32, i32),
    pub category: MapMarkerCategory,
    pub marker_type: u16,
    pub visible: bool,
    pub discovered: bool,
    pub can_travel: bool,
    pub is_quest_target: bool,
    pub distance_meters: f32,
}

/// Complete data-driven snapshot of the Pip-Boy Mojave World Map.
#[derive(Clone, Debug)]
pub struct WorldMapData {
    pub world_edid: String,
    pub bounds_min: [f32; 2],
    pub bounds_max: [f32; 2],
    pub player_pos: [f32; 2],
    pub player_yaw_deg: f32,
    pub markers: Vec<WorldMapMarkerEntry>,
    pub total_world_markers: usize,
    pub discovered_count: usize,
    pub quest_target_pos: Option<[f32; 2]>,
    pub fast_travel_enabled: bool,
    pub in_interior: bool,
    pub enemies_nearby: bool,
}

/// Emitted when approaching within `PROXIMITY_DISCOVERY_RADIUS` of an undiscovered ESM `MapMarker`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMarkerEvent {
    pub form_id: u32,
    pub edid: String,
    pub name: String,
    pub xp_gained: u32,
    pub leveled_up_msg: Option<String>,
}

/// Validated World Map Fast Travel destination ready for scene transition.
#[derive(Clone, Debug, PartialEq)]
pub struct FastTravelDestination {
    pub marker_id: u32,
    pub name: String,
    pub world_edid: String,
    pub pos: Vec3,
    pub yaw_deg: f32,
    pub grid: (i32, i32),
    pub cell_spec: String,
    pub travel_hours: f32,
}

/// Authentic Fallout reasons preventing World Map Fast Travel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastTravelBlockReason {
    DisabledByScript,
    Indoors,
    EnemiesNearby,
    Undiscovered,
    MarkerNotFound,
}

impl FastTravelBlockReason {
    pub fn message_en(self) -> &'static str {
        match self {
            Self::DisabledByScript => "Fast travel is currently unavailable.",
            Self::Indoors => "You cannot fast travel from this location (indoors).",
            Self::EnemiesNearby => "You cannot fast travel when enemies are nearby.",
            Self::Undiscovered => "You have not discovered this location yet.",
            Self::MarkerNotFound => "Selected map marker is unavailable.",
        }
    }

    pub fn message_zh(self) -> &'static str {
        match self {
            Self::DisabledByScript => "当前无法快速旅行。",
            Self::Indoors => "室内无法使用快速旅行。",
            Self::EnemiesNearby => "附近有敌人，无法快速旅行！",
            Self::Undiscovered => "尚未发现该地点，无法快速旅行。",
            Self::MarkerNotFound => "目标地图标记不可用。",
        }
    }
}

impl WorldMapData {
    /// Build the live Pip-Boy Mojave World Map directly from real `EsmIndex::map_markers`,
    /// `RpgState` discovery/visibility sets, and the active tracked `QUST` `QSTA` objective!
    pub fn build(
        esm: &EsmIndex,
        rpg: &RpgState,
        world_edid: &str,
        player_pos: Vec3,
        player_yaw_deg: f32,
        is_interior: bool,
        enemies_nearby: bool,
    ) -> Self {
        let mut all_world_markers: Vec<&MapMarkerRecord> =
            esm.map_markers_in_world(world_edid).collect();
        if all_world_markers.is_empty() && !world_edid.eq_ignore_ascii_case("WastelandNV") {
            all_world_markers = esm.map_markers_in_world("WastelandNV").collect();
        }
        let total_world_markers = all_world_markers.len();

        // Compute Mojave topographic bounding box directly from real ESM marker coordinates
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for m in &all_world_markers {
            min_x = min_x.min(m.pos[0]);
            max_x = max_x.max(m.pos[0]);
            min_y = min_y.min(m.pos[1]);
            max_y = max_y.max(m.pos[1]);
        }
        if !min_x.is_finite() || (max_x - min_x) < 4096.0 {
            min_x = -120_000.0;
            max_x = 115_000.0;
            min_y = -130_000.0;
            max_y = 155_000.0;
        } else {
            let pad_x = ((max_x - min_x) * 0.06).max(8192.0);
            let pad_y = ((max_y - min_y) * 0.06).max(8192.0);
            min_x -= pad_x;
            max_x += pad_x;
            min_y -= pad_y;
            max_y += pad_y;
        }

        // Resolve active tracked quest `QSTA` exterior position (if any) to pulse the matching landmark!
        let quest_target_pos = resolve_tracked_quest_exterior_xy(esm, rpg);

        let show_all_flag = rpg.map_all_visible
            || rpg.map_all_reachable
            || *rpg
                .script_locals
                .get(&(crate::script::PLAYER_REF_ID, 0xFF29))
                .unwrap_or(&0.0)
                > 0.5;

        let mut markers = Vec::with_capacity(all_world_markers.len());
        let mut discovered_count = 0usize;
        for m in all_world_markers {
            let display_name = if !m.full_name.trim().is_empty() {
                m.full_name.trim().to_string()
            } else if !m.edid.trim().is_empty() {
                m.edid.trim().to_string()
            } else {
                continue;
            };

            let legacy_disc = rpg.discovered_locations.contains(&display_name)
                || (!m.edid.is_empty() && rpg.discovered_locations.contains(&m.edid));
            let discovered = rpg.map_all_reachable
                || rpg.discovered_map_markers.contains(&m.form_id)
                || (m.is_initially_visible() && m.can_initially_travel())
                || legacy_disc;
            let visible = discovered
                || m.is_initially_visible()
                || rpg.visible_map_markers.contains(&m.form_id)
                || rpg.shown_map_markers.contains(&m.form_id)
                || (show_all_flag && !m.is_show_all_hidden());

            if discovered {
                discovered_count += 1;
            }
            if !visible {
                continue;
            }

            let dx = m.pos[0] - player_pos.x;
            let dy = m.pos[1] - player_pos.y;
            let dist_u = dx.hypot(dy);
            let is_quest_target = quest_target_pos
                .map(|qxy| (m.pos[0] - qxy[0]).hypot(m.pos[1] - qxy[1]) <= 6500.0)
                .unwrap_or(false);

            markers.push(WorldMapMarkerEntry {
                form_id: m.form_id,
                edid: m.edid.clone(),
                name: display_name,
                world_edid: if m.world_edid.is_empty() {
                    "WastelandNV".to_string()
                } else {
                    m.world_edid.clone()
                },
                pos: m.pos,
                rot_z: m.rot_z,
                grid: m.grid(),
                category: MapMarkerCategory::from_tnam(m.marker_type),
                marker_type: m.marker_type,
                visible,
                discovered,
                can_travel: discovered && rpg.fast_travel_enabled && !is_interior && !enemies_nearby,
                is_quest_target,
                distance_meters: dist_u / UNITS_PER_METER,
            });
        }

        // Deterministic sort: discovered first by distance, then visible-undiscovered by distance
        markers.sort_by(|a, b| {
            b.discovered
                .cmp(&a.discovered)
                .then_with(|| a.distance_meters.total_cmp(&b.distance_meters))
                .then_with(|| a.form_id.cmp(&b.form_id))
        });

        Self {
            world_edid: world_edid.to_string(),
            bounds_min: [min_x, min_y],
            bounds_max: [max_x, max_y],
            player_pos: [player_pos.x, player_pos.y],
            player_yaw_deg,
            markers,
            total_world_markers,
            discovered_count,
            quest_target_pos,
            fast_travel_enabled: rpg.fast_travel_enabled,
            in_interior: is_interior,
            enemies_nearby,
        }
    }

    /// Select the spatially closest marker in the given 2D screen/world direction `(dir_x, dir_y)`
    /// (`+X` = East, `+Y` = North) from `current_idx`, or wrap cleanly if none lies in that half-plane.
    pub fn navigate_direction(&self, current_idx: usize, dir_x: f32, dir_y: f32) -> usize {
        if self.markers.is_empty() {
            return 0;
        }
        let cur_idx = current_idx.min(self.markers.len() - 1);
        let cur = &self.markers[cur_idx];
        let mut best: Option<(usize, f32)> = None;
        for (i, m) in self.markers.iter().enumerate() {
            if i == cur_idx {
                continue;
            }
            let dx = m.pos[0] - cur.pos[0];
            let dy = m.pos[1] - cur.pos[1];
            let along = dx * dir_x + dy * dir_y;
            if along <= 100.0 {
                continue;
            }
            let perp = (dx * (-dir_y) + dy * dir_x).abs();
            // Favor markers aligned along the pressed D-Pad axis
            let score = along + perp * 2.2;
            if best.map(|(_, bs)| score < bs).unwrap_or(true) {
                best = Some((i, score));
            }
        }
        if let Some((idx, _)) = best {
            idx
        } else {
            // Smooth wrap-around cycling when reaching map edge
            if dir_x > 0.0 || dir_y < 0.0 {
                (cur_idx + 1) % self.markers.len()
            } else {
                (cur_idx + self.markers.len() - 1) % self.markers.len()
            }
        }
    }

    /// Find index of the marker closest to the player's current world XY position.
    pub fn nearest_marker_to_player(&self) -> usize {
        self.markers
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.distance_meters.total_cmp(&b.distance_meters))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

/// Resolve the active tracked quest's exterior world XY coordinate (if its current `QSTA` target
/// ref lives in `WastelandNV` or an interior connected to `WastelandNV`).
fn resolve_tracked_quest_exterior_xy(esm: &EsmIndex, rpg: &RpgState) -> Option<[f32; 2]> {
    let qid = rpg
        .tracked_quest_id
        .or_else(|| rpg.quests.iter().find(|q| !q.completed).map(|q| q.quest_id))?;
    let qrec = esm.quests.get(&qid)?;
    for obj in &qrec.objectives {
        if !rpg.displayed_objectives.contains(&(qid, obj.index))
            || rpg.completed_objectives.contains(&(qid, obj.index))
        {
            continue;
        }
        for &tref in &obj.target_refs {
            if let Some(&pos) = esm.persistent_positions.get(&tref) {
                if let Some(&owner) = esm.door_owners.get(&tref) {
                    if matches!(owner, openbryo_formats::esm::DoorOwner::World { .. }) {
                        return Some([pos[0], pos[1]]);
                    }
                    // Interior target: resolve via first outgoing XTEL door into exterior worldspace
                    if let Some(dp) = esm.door_portals.iter().find(|d| d.source_owner == owner) {
                        return Some([dp.dest_pos[0], dp.dest_pos[1]]);
                    }
                }
            }
        }
    }
    None
}

/// Check proximity against ALL `WastelandNV` ESM `MapMarker`s when outdoors; approaching within
/// `PROXIMITY_DISCOVERY_RADIUS` (`2200u`) discovers the landmark, persists it in
/// `rpg.discovered_map_markers` & `rpg.visible_map_markers`, and awards `+10 XP`!
pub fn check_map_marker_proximity_discovery(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    world_edid: &str,
    is_interior: bool,
    player_pos: Vec3,
) -> Option<DiscoveredMarkerEvent> {
    if is_interior {
        return None;
    }
    let radius_sq = PROXIMITY_DISCOVERY_RADIUS * PROXIMITY_DISCOVERY_RADIUS;
    let mut best: Option<(&MapMarkerRecord, f32)> = None;
    for m in esm.map_markers_in_world(world_edid) {
        if rpg.discovered_map_markers.contains(&m.form_id) {
            continue;
        }
        if m.full_name.trim().is_empty() && m.edid.trim().is_empty() {
            continue;
        }
        let dx = m.pos[0] - player_pos.x;
        let dy = m.pos[1] - player_pos.y;
        let d2 = dx * dx + dy * dy;
        if d2 <= radius_sq && best.map(|(_, bd2)| d2 < bd2).unwrap_or(true) {
            best = Some((m, d2));
        }
    }

    let (marker, _) = best?;
    let name = if !marker.full_name.trim().is_empty() {
        marker.full_name.trim().to_string()
    } else {
        marker.edid.trim().to_string()
    };

    rpg.discovered_map_markers.insert(marker.form_id);
    rpg.visible_map_markers.insert(marker.form_id);
    rpg.shown_map_markers.insert(marker.form_id);
    rpg.discover_location(&name);
    if !marker.edid.is_empty() {
        rpg.discover_location(&marker.edid);
    }
    let leveled_up_msg = rpg.award_xp(LOCATION_DISCOVERY_XP);

    Some(DiscoveredMarkerEvent {
        form_id: marker.form_id,
        edid: marker.edid.clone(),
        name,
        xp_gained: LOCATION_DISCOVERY_XP,
        leveled_up_msg,
    })
}

/// Validate a World Map Fast Travel request to `marker_id`, honoring `rpg.fast_travel_enabled`,
/// indoors check, nearby-enemies check, and discovery state!
pub fn validate_fast_travel(
    esm: &EsmIndex,
    rpg: &RpgState,
    marker_id: u32,
    player_pos: Vec3,
    is_interior: bool,
    enemies_nearby: bool,
) -> std::result::Result<FastTravelDestination, FastTravelBlockReason> {
    if !rpg.fast_travel_enabled {
        return Err(FastTravelBlockReason::DisabledByScript);
    }
    if is_interior {
        return Err(FastTravelBlockReason::Indoors);
    }
    if enemies_nearby {
        return Err(FastTravelBlockReason::EnemiesNearby);
    }
    let marker = esm
        .find_map_marker_by_id(marker_id)
        .ok_or(FastTravelBlockReason::MarkerNotFound)?;
    let discovered = rpg.map_all_reachable
        || rpg.discovered_map_markers.contains(&marker.form_id)
        || (marker.is_initially_visible() && marker.can_initially_travel());
    if !discovered {
        return Err(FastTravelBlockReason::Undiscovered);
    }

    let name = if !marker.full_name.trim().is_empty() {
        marker.full_name.trim().to_string()
    } else {
        marker.edid.clone()
    };
    let world_edid = if marker.world_edid.is_empty() {
        "WastelandNV".to_string()
    } else {
        marker.world_edid.clone()
    };
    let grid = (
        (marker.pos[0] / CELL_SIZE).floor() as i32,
        (marker.pos[1] / CELL_SIZE).floor() as i32,
    );
    let dist_u = (marker.pos[0] - player_pos.x).hypot(marker.pos[1] - player_pos.y);
    // Authentic FNV travel duration (~1 in-game hour per ~35,000 units = ~500 m wasteland walk)
    let travel_hours = (dist_u / 35_000.0).clamp(0.5, 12.0);

    Ok(FastTravelDestination {
        marker_id: marker.form_id,
        name,
        world_edid,
        pos: Vec3::from_array(marker.pos),
        yaw_deg: marker.rot_z.to_degrees().rem_euclid(360.0),
        grid,
        cell_spec: format!("{},{}", grid.0, grid.1),
        travel_hours,
    })
}

/// Reveal and optionally make fast-travelable a `MapMarker` (called by `SCDA` `ShowMap`).
pub fn reveal_map_marker(esm: &EsmIndex, rpg: &mut RpgState, marker_id: u32, can_travel: bool) {
    rpg.visible_map_markers.insert(marker_id);
    rpg.shown_map_markers.insert(marker_id);
    if can_travel {
        rpg.discovered_map_markers.insert(marker_id);
        if let Some(m) = esm.find_map_marker_by_id(marker_id) {
            if !m.full_name.is_empty() {
                rpg.discover_location(&m.full_name);
            }
            if !m.edid.is_empty() {
                rpg.discover_location(&m.edid);
            }
        }
    }
}

/// Reveal all non-hidden ESM `MapMarker`s (called by `SCDA` `ShowAllMapMarkers`).
pub fn reveal_all_map_markers(esm: &EsmIndex, rpg: &mut RpgState, can_travel: bool) {
    for m in &esm.map_markers {
        if m.is_show_all_hidden() {
            continue;
        }
        rpg.visible_map_markers.insert(m.form_id);
        rpg.shown_map_markers.insert(m.form_id);
        if can_travel {
            rpg.discovered_map_markers.insert(m.form_id);
            if !m.full_name.is_empty() {
                rpg.discover_location(&m.full_name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn sample_esm() -> EsmIndex {
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
        .with_map_markers(vec![
            MapMarkerRecord {
                form_id: 0x000C_DF51,
                edid: "Goodsprings".into(),
                full_name: "好泉镇".into(),
                world_id: 0x000D_A726,
                world_edid: "WastelandNV".into(),
                pos: [-70992.0, 2560.0, 9344.0],
                rot_z: 0.0,
                flags: 0,
                marker_type: 3,
            },
            MapMarkerRecord {
                form_id: 0x000C_DF46,
                edid: "PrimmMapMarker".into(),
                full_name: "普里姆".into(),
                world_id: 0x000D_A726,
                world_edid: "WastelandNV".into(),
                pos: [-56752.0, -52992.0, 5824.0],
                rot_z: 0.5,
                flags: 0x01, // Visible only, not yet discovered
                marker_type: 1,
            },
            MapMarkerRecord {
                form_id: 0x0009_289B,
                edid: "NovacMapMarker".into(),
                full_name: "诺瓦克".into(),
                world_id: 0x000D_A726,
                world_edid: "WastelandNV".into(),
                pos: [22205.0, -32624.0, 7057.0],
                rot_z: 1.0,
                flags: 0x03, // Visible + CanTravelTo
                marker_type: 3,
            },
        ])
    }

    #[test]
    fn proximity_discovery_awards_xp_and_unlocks_fast_travel() {
        let esm = sample_esm();
        let mut rpg = RpgState::new_game(&esm);
        let xp0 = rpg.xp;

        // Indoors never triggers exterior discovery
        assert!(check_map_marker_proximity_discovery(
            &esm,
            &mut rpg,
            "WastelandNV",
            true,
            Vec3::new(-70900.0, 2500.0, 9344.0)
        )
        .is_none());

        // Outdoors within 2200u of Goodsprings discovers it and grants +10 XP
        let ev = check_map_marker_proximity_discovery(
            &esm,
            &mut rpg,
            "WastelandNV",
            false,
            Vec3::new(-70500.0, 2400.0, 9344.0),
        )
        .expect("should discover Goodsprings");
        assert_eq!(ev.form_id, 0x000C_DF51);
        assert_eq!(ev.name, "好泉镇");
        assert_eq!(ev.xp_gained, 10);
        assert_eq!(rpg.xp, xp0 + 10);
        assert!(rpg.discovered_map_markers.contains(&0x000C_DF51));

        // Second check at same spot does not re-trigger
        assert!(check_map_marker_proximity_discovery(
            &esm,
            &mut rpg,
            "WastelandNV",
            false,
            Vec3::new(-70500.0, 2400.0, 9344.0)
        )
        .is_none());

        // Fast Travel validation enforces indoors, enemies, and discovery
        assert_eq!(
            validate_fast_travel(&esm, &rpg, 0x000C_DF46, Vec3::ZERO, false, false),
            Err(FastTravelBlockReason::Undiscovered)
        );
        assert_eq!(
            validate_fast_travel(&esm, &rpg, 0x0009_289B, Vec3::ZERO, true, false),
            Err(FastTravelBlockReason::Indoors)
        );
        assert_eq!(
            validate_fast_travel(&esm, &rpg, 0x0009_289B, Vec3::ZERO, false, true),
            Err(FastTravelBlockReason::EnemiesNearby)
        );

        let dest = validate_fast_travel(
            &esm,
            &rpg,
            0x0009_289B,
            Vec3::new(-70992.0, 2560.0, 9344.0),
            false,
            false,
        )
        .expect("Novac should be fast-travelable");
        assert_eq!(dest.name, "诺瓦克");
        assert_eq!(dest.grid, (5, -8));
        assert!(dest.travel_hours >= 2.0);
    }

    #[test]
    fn world_map_data_builds_markers_and_navigates_directions() {
        let esm = sample_esm();
        let mut rpg = RpgState::new_game(&esm);
        reveal_map_marker(&esm, &mut rpg, 0x000C_DF51, true);
        let wm = WorldMapData::build(
            &esm,
            &rpg,
            "WastelandNV",
            Vec3::new(-70992.0, 2560.0, 9344.0),
            0.0,
            false,
            false,
        );
        assert_eq!(wm.total_world_markers, 3);
        assert_eq!(wm.markers.len(), 3);
        assert_eq!(wm.discovered_count, 2); // Goodsprings + Novac
        let nearest = wm.nearest_marker_to_player();
        assert_eq!(wm.markers[nearest].form_id, 0x000C_DF51);
        let east = wm.navigate_direction(nearest, 1.0, 0.0);
        assert_ne!(east, nearest);
    }
}
