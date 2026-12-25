//! Real Data-Driven Mojave World Map (`WastelandNV` `MapMarker` `REFR`s), proximity discovery
//! (+10 XP), active quest objective marker highlighting, and Fast Travel validation.

use openbryo_formats::esm::{EsmIndex, MapMarkerRecord};
use openbryo_formats::math::Vec3;

use crate::rpg::{QuestWaypoint, RpgState};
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
    BlockedByWorldspace,
    EnemiesNearby,
    Undiscovered,
    MarkerNotFound,
}

impl FastTravelBlockReason {
    pub fn message_en(self) -> &'static str {
        match self {
            Self::DisabledByScript => "Fast travel is currently unavailable.",
            Self::Indoors => "You cannot fast travel from this location (indoors).",
            Self::BlockedByWorldspace => "You cannot fast travel from this location.",
            Self::EnemiesNearby => "You cannot fast travel when enemies are nearby.",
            Self::Undiscovered => "You have not discovered this location yet.",
            Self::MarkerNotFound => "Selected map marker is unavailable.",
        }
    }

    pub fn message_zh(self) -> &'static str {
        match self {
            Self::DisabledByScript => "当前无法快速旅行。",
            Self::Indoors => "室内无法使用快速旅行。",
            Self::BlockedByWorldspace => "当前区域无法使用快速旅行。",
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
        Self::build_with_waypoint(esm, rpg, world_edid, player_pos, player_yaw_deg,
            is_interior, enemies_nearby, None)
    }

    /// Use the live HUD result for outdoor maps. A missing position on a supplied
    /// waypoint is authoritative, including disabled and unreachable targets.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_waypoint(
        esm: &EsmIndex,
        rpg: &RpgState,
        world_edid: &str,
        player_pos: Vec3,
        player_yaw_deg: f32,
        is_interior: bool,
        enemies_nearby: bool,
        waypoint: Option<&QuestWaypoint>,
    ) -> Self {
        let cur_world = esm
            .find_world(world_edid)
            .or_else(|| esm.default_world());
        let world_allows_fast_travel = is_interior
            || cur_world.map(|w| w.can_fast_travel()).unwrap_or(true);
        let eff_fast_travel_enabled = rpg.fast_travel_enabled && world_allows_fast_travel;

        // Resolve displayed worldspace & projected player XY:
        // - If the current child worldspace sets `PNAM & WORLD_PNAM_USE_MAP`, project the player
        //   up into its `WNAM` parent map via `ONAM` (matching vanilla FNV Strip/Freeside behavior).
        // - Otherwise display the current worldspace's own markers if present; if none exist,
        //   project into the nearest `WNAM` parent / primary worldspace that carries markers.
        let mut display_world_edid = world_edid.to_string();
        let mut eff_player_xy = [player_pos.x, player_pos.y];
        let mut all_world_markers: Vec<&MapMarkerRecord> = Vec::new();
        if let Some(cw) = cur_world {
            if cw.use_parent_flag(openbryo_formats::esm::WORLD_PNAM_USE_MAP) {
                let (map_w, proj_xy) = esm.project_world_pos_to_map_parent(cw, eff_player_xy);
                let parent_markers: Vec<&MapMarkerRecord> =
                    esm.map_markers_in_world(&map_w.edid).collect();
                if !parent_markers.is_empty() {
                    display_world_edid = map_w.edid.clone();
                    eff_player_xy = proj_xy;
                    all_world_markers = parent_markers;
                }
            }
            if all_world_markers.is_empty() {
                let own: Vec<&MapMarkerRecord> = esm.map_markers_in_world(&cw.edid).collect();
                if !own.is_empty() {
                    display_world_edid = cw.edid.clone();
                    all_world_markers = own;
                } else {
                    let mut walker = cw;
                    let mut xy = eff_player_xy;
                    for _ in 0..8 {
                        let Some(pw) = esm.parent_world(walker) else {
                            break;
                        };
                        xy = walker.project_to_parent_xy(xy);
                        walker = pw;
                        let pm: Vec<&MapMarkerRecord> =
                            esm.map_markers_in_world(&walker.edid).collect();
                        if !pm.is_empty() {
                            display_world_edid = walker.edid.clone();
                            eff_player_xy = xy;
                            all_world_markers = pm;
                            break;
                        }
                    }
                }
            }
        }
        if all_world_markers.is_empty() {
            let direct: Vec<&MapMarkerRecord> = esm.map_markers_in_world(world_edid).collect();
            if !direct.is_empty() {
                all_world_markers = direct;
            } else {
                let def = esm.default_world_edid();
                if !def.is_empty() && !def.eq_ignore_ascii_case(world_edid) {
                    display_world_edid = def.to_string();
                    all_world_markers = esm.map_markers_in_world(def).collect();
                } else if !esm.map_markers.is_empty() {
                    display_world_edid = esm.map_markers[0].world_edid.clone();
                    all_world_markers = esm
                        .map_markers_in_world(&display_world_edid)
                        .collect();
                }
            }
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

        // Keep the compass, player and quest in one map projection. Never draw
        // interior coordinates on an exterior map or assume unrelated worlds
        // use the same origin simply because the fallback map has landmarks.
        let quest_target_pos = esm.find_world(world_edid).and_then(|source| {
            let shown = esm.find_world(&display_world_edid)?;
            let point = match waypoint {
                Some(wp) if !is_interior => wp.world_pos?,
                Some(wp) if wp.world_pos.is_none() => return None,
                _ => rpg.map_quest_point(esm, source.form_id, (!is_interior).then_some(player_pos))?,
            };
            esm.project_world_pos_to_ancestor(source, shown.form_id, [point.x, point.y])
                .filter(|xy| xy.iter().all(|v| v.is_finite()))
        });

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

            let dx = m.pos[0] - eff_player_xy[0];
            let dy = m.pos[1] - eff_player_xy[1];
            let dist_u = dx.hypot(dy);
            markers.push(WorldMapMarkerEntry {
                form_id: m.form_id,
                edid: m.edid.clone(),
                name: display_name,
                world_edid: if m.world_edid.is_empty() {
                    esm.default_world_edid().to_string()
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
                can_travel: discovered
                    && eff_fast_travel_enabled
                    && !is_interior
                    && !enemies_nearby,
                is_quest_target: false,
                distance_meters: dist_u / UNITS_PER_METER,
            });
        }

        // The UI rings only one visible landmark. Preserve the existing search
        // radius, selection indices and fast-travel policy.
        if let Some([x,y]) = quest_target_pos {
            if let Some((_, marker)) = markers.iter_mut()
                .filter(|m| rpg.is_ref_enabled(esm, m.form_id) && !rpg.destroyed_refs.contains(&m.form_id))
                .map(|m| ((m.pos[0] - x).hypot(m.pos[1] - y), m))
                .filter(|(distance, _)| *distance <= 6500.)
                .min_by(|a,b| a.0.total_cmp(&b.0).then_with(|| a.1.form_id.cmp(&b.1.form_id)))
            {
                marker.is_quest_target = true;
            }
        }

        // Deterministic sort: discovered first by distance, then visible-undiscovered by distance
        markers.sort_by(|a, b| {
            b.discovered
                .cmp(&a.discovered)
                .then_with(|| a.distance_meters.total_cmp(&b.distance_meters))
                .then_with(|| a.form_id.cmp(&b.form_id))
        });

        Self {
            world_edid: display_world_edid,
            bounds_min: [min_x, min_y],
            bounds_max: [max_x, max_y],
            player_pos: eff_player_xy,
            player_yaw_deg,
            markers,
            total_world_markers,
            discovered_count,
            quest_target_pos,
            fast_travel_enabled: eff_fast_travel_enabled,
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
    validate_fast_travel_from_world(
        esm,
        rpg,
        "",
        marker_id,
        player_pos,
        is_interior,
        enemies_nearby,
    )
}

/// Validate a World Map Fast Travel request from `current_world_edid` to `marker_id`, also
/// enforcing `WRLD::DATA` `WORLD_DATA_CANT_FAST_TRAVEL` (`0x02`) and projecting cross-world
/// travel distance via `ONAM` when traveling between a child worldspace and its `WNAM` parent.
pub fn validate_fast_travel_from_world(
    esm: &EsmIndex,
    rpg: &RpgState,
    current_world_edid: &str,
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
    let cur_world = if !current_world_edid.trim().is_empty() {
        esm.find_world(current_world_edid)
    } else {
        None
    };
    if let Some(cw) = cur_world {
        if !cw.can_fast_travel() {
            return Err(FastTravelBlockReason::BlockedByWorldspace);
        }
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
        esm.find_world_by_id(marker.world_id)
            .map(|w| w.edid.clone())
            .unwrap_or_else(|| esm.default_world_edid().to_string())
    } else {
        marker.world_edid.clone()
    };
    let land_pos = marker.fast_travel_pos();
    let land_rot_z = marker.fast_travel_rot_z();
    let grid = (
        (land_pos[0] / CELL_SIZE).floor() as i32,
        (land_pos[1] / CELL_SIZE).floor() as i32,
    );
    let mut from_xy = [player_pos.x, player_pos.y];
    let mut to_xy = [land_pos[0], land_pos[1]];
    if let (Some(cw), Some(dw)) = (cur_world, esm.find_world(&world_edid)) {
        if cw.form_id != dw.form_id {
            if let Some(p) = esm.project_world_pos_to_ancestor(cw, dw.form_id, from_xy) {
                from_xy = p;
            } else if let Some(p) = esm.project_world_pos_to_ancestor(dw, cw.form_id, to_xy) {
                to_xy = p;
            } else {
                let (croot, cxy) = esm.project_world_pos_to_map_parent(cw, from_xy);
                let (droot, dxy) = esm.project_world_pos_to_map_parent(dw, to_xy);
                if croot.form_id == droot.form_id {
                    from_xy = cxy;
                    to_xy = dxy;
                }
            }
        }
    }
    let dist_u = (to_xy[0] - from_xy[0]).hypot(to_xy[1] - from_xy[1]);
    // Authentic FNV travel duration (~1 in-game hour per ~35,000 units = ~500 m wasteland walk)
    let travel_hours = (dist_u / 35_000.0).clamp(0.5, 12.0);

    Ok(FastTravelDestination {
        marker_id: marker.form_id,
        name,
        world_edid,
        pos: Vec3::from_array(land_pos),
        yaw_deg: land_rot_z.to_degrees().rem_euclid(360.0),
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
                travel_pos: None,
                travel_rot_z: None,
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
                travel_pos: None,
                travel_rot_z: None,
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
                travel_pos: None,
                travel_rot_z: None,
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

    #[test]
    fn world_map_projects_only_valid_waypoints_and_preserves_selection_order() {
        use openbryo_formats::esm::{WorldMeta, WORLD_PNAM_USE_MAP};
        let mut esm = sample_esm();
        let parent = WorldMeta { form_id: 1, edid: "Parent".into(), ..Default::default() };
        let child = WorldMeta { form_id: 2, edid: "Child".into(), parent_world_id: Some(1),
            parent_use_flags: WORLD_PNAM_USE_MAP, parent_map_scale: 2.,
            parent_map_offset: [10000., 20000.], ..Default::default() };
        let other = WorldMeta { form_id: 3, edid: "Other".into(), ..Default::default() };
        esm.worlds = vec![parent, child, other];
        for (n, marker) in esm.map_markers.iter_mut().enumerate() {
            marker.world_id = 1;
            marker.world_edid = "Parent".into();
            marker.pos = [10000. + n as f32 * 100., 20000., 0.];
        }
        let mut state = RpgState::default();
        state.map_all_visible = true;
        let point = QuestWaypoint {
            quest_title: "Journey".into(), label: "Visit".into(),
            world_pos: Some(Vec3::new(101., 0., 10.)), distance_meters: None,
            bearing_deg: None, rel_bearing_deg: None,
            target_kind: crate::rpg::WaypointTargetKind::Actor,
        };
        let build = |world, interior, wp| WorldMapData::build_with_waypoint(&esm, &state, world,
            Vec3::new(1., 2., 0.), 0., interior, false, Some(wp));
        let map = build("Child", false, &point);
        assert_eq!(map.world_edid, "Parent");
        assert_eq!(map.player_pos, [10002., 20004.]);
        assert_eq!(map.quest_target_pos, Some([10202., 20000.]));
        let pulsing = map.markers.iter().filter(|m| m.is_quest_target).collect::<Vec<_>>();
        assert_eq!(pulsing.len(), 1);
        assert_eq!(pulsing[0].form_id, esm.map_markers[2].form_id);
        assert_eq!(map.markers[map.nearest_marker_to_player()].form_id, esm.map_markers[0].form_id);
        let absent = QuestWaypoint { world_pos: None, ..point.clone() };
        let no_target = build("Child", false, &absent);
        assert!(no_target.quest_target_pos.is_none());
        assert!(no_target.markers.iter().all(|m| !m.is_quest_target));
        assert!(map.markers.iter().map(|m| (m.form_id, m.can_travel))
            .eq(no_target.markers.iter().map(|m| (m.form_id, m.can_travel))));
        assert!(build("Child", true, &point).quest_target_pos.is_none());
        assert!(build("Other", false, &point).quest_target_pos.is_none());
        assert!(build("Unknown", false, &point).quest_target_pos.is_none());
    }

    #[test]
    fn world_map_projects_child_world_via_onam_and_blocks_cant_fast_travel() {
        let mut parent = openbryo_formats::esm::WorldMeta {
            form_id: 0x0001_0000,
            edid: "MainWorld".into(),
            full_name: "Main".into(),
            ..Default::default()
        };
        let mut child_ok = openbryo_formats::esm::WorldMeta {
            form_id: 0x0002_0000,
            edid: "Strip".into(),
            full_name: "Strip".into(),
            parent_world_id: Some(0x0001_0000),
            parent_use_flags: openbryo_formats::esm::WORLD_PNAM_USE_MAP,
            parent_map_scale: 1.0,
            parent_map_offset: [-20_500.0, 88_000.0],
            flags: openbryo_formats::esm::WORLD_DATA_SMALL_WORLD,
            ..Default::default()
        };
        let child_blocked = openbryo_formats::esm::WorldMeta {
            form_id: 0x0003_0000,
            edid: "Fort".into(),
            full_name: "Fort".into(),
            parent_world_id: Some(0x0001_0000),
            parent_use_flags: openbryo_formats::esm::WORLD_PNAM_USE_MAP,
            flags: openbryo_formats::esm::WORLD_DATA_SMALL_WORLD
                | openbryo_formats::esm::WORLD_DATA_CANT_FAST_TRAVEL,
            ..Default::default()
        };
        parent.grid_index.insert((0, 0), 0);
        child_ok.grid_index.insert((0, 0), 0);
        let mut esm = sample_esm();
        esm.worlds = vec![parent, child_ok, child_blocked];
        esm.map_markers[0].world_id = 0x0001_0000;
        esm.map_markers[0].world_edid = "MainWorld".into();
        let mut rpg = RpgState::new_game(&esm);
        reveal_map_marker(&esm, &mut rpg, esm.map_markers[0].form_id, true);

        let wm = WorldMapData::build(&esm, &rpg, "Strip", Vec3::new(1000.0, 8000.0, 0.0), 0.0, false, false);
        assert_eq!(wm.world_edid, "MainWorld");
        assert!((wm.player_pos[0] - (-19_500.0)).abs() < 0.5);
        assert!((wm.player_pos[1] - 96_000.0).abs() < 0.5);
        assert!(wm.fast_travel_enabled);

        assert_eq!(
            validate_fast_travel_from_world(&esm, &rpg, "Fort", esm.map_markers[0].form_id, Vec3::ZERO, false, false),
            Err(FastTravelBlockReason::BlockedByWorldspace)
        );
        let dest = validate_fast_travel_from_world(
            &esm,
            &rpg,
            "Strip",
            esm.map_markers[0].form_id,
            Vec3::new(1000.0, 8000.0, 0.0),
            false,
            false,
        )
        .expect("cross-world fast travel from Strip to MainWorld allowed");
        assert_eq!(dest.world_edid, "MainWorld");
    }

    #[test]
    fn fast_travel_lands_at_xlkr_heading_while_keeping_marker_pin_pos() {
        let mut esm = sample_esm();
        esm.map_markers[2].travel_pos = Some([95607.0, 38331.0, 5744.0]);
        esm.map_markers[2].travel_rot_z = Some(5.27);
        let rpg = RpgState::new_game(&esm);
        let dest = validate_fast_travel(
            &esm,
            &rpg,
            esm.map_markers[2].form_id,
            Vec3::ZERO,
            false,
            false,
        )
        .expect("Novac marker is initially fast-travelable");
        assert_eq!(dest.pos, Vec3::new(95607.0, 38331.0, 5744.0));
        assert_eq!(dest.grid, (23, 9));
        assert!((dest.yaw_deg - 5.27f32.to_degrees().rem_euclid(360.0)).abs() < 1e-3);
    }
}
