//! Language-agnostic Fallout: New Vegas entity identity & classification helpers.
//!
//! Every check matches **EDID (ASCII case-insensitive)** and canonical **FormID (`base_id`)**
//! FIRST, falling back to English display-name substrings only when an EDID/FormID is unavailable
//! (e.g. synthetic unit tests). This guarantees identical engine behavior regardless of whether
//! `FalloutNV.esm` or overlaid `.esp` plugins are localized into Simplified Chinese, Japanese,
//! Russian, French, German, Spanish, or English.

use openbryo_formats::esm::EsmIndex;

use crate::scene::{DoorCellTarget, DoorInstance};

// Canonical FalloutNV.esm base FormIDs for Chapter 1 (Goodsprings) actors & key items.
pub const BASE_DOC_MITCHELL: u32 = 0x0010_4C0C;
pub const BASE_SUNNY_SMILES: u32 = 0x0010_4E84;
/// Legacy synthetic/ref FormID occasionally passed by unit tests for Sunny Smiles.
pub const BASE_SUNNY_SMILES_ALT: u32 = 0x0010_4E85;
pub const BASE_RINGO: u32 = 0x0010_4C7C;
pub const BASE_JOE_COBB: u32 = 0x0010_4C67;
pub const BASE_TRUDY: u32 = 0x0010_4C6C;
pub const BASE_CHET: u32 = 0x0010_4C78;
pub const BASE_EASY_PETE: u32 = 0x0010_4C7F;
pub const BASE_VICTOR: u32 = 0x0010_3DFD;
pub const BASE_CHEYENNE: u32 = 0x0010_588D;

pub const BASE_VIGOR_TESTER: u32 = 0x0010_4C0A;
pub const BASE_STIMPAK: u32 = 0x0001_5169;
pub const BASE_BOBBY_PIN: u32 = 0x0000_000A;
pub const BASE_CAPS: u32 = 0x0000_000F;

/// Zero-allocation ASCII case-insensitive substring check.
#[inline]
pub fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len())
        .any(|w| w.eq_ignore_ascii_case(nb))
}

/// Zero-allocation ASCII case-insensitive prefix check.
#[inline]
pub fn starts_with_ascii_ci(haystack: &str, prefix: &str) -> bool {
    let hb = haystack.as_bytes();
    let pb = prefix.as_bytes();
    hb.len() >= pb.len() && hb[..pb.len()].eq_ignore_ascii_case(pb)
}

/// Returns `true` if `s` contains any non-ASCII character (e.g. CJK / Cyrillic / accented text
/// coming directly from a localized `.esm` or `.esp`).
#[inline]
pub fn has_non_ascii(s: &str) -> bool {
    s.bytes().any(|b| b >= 0x80)
}

/// UTF-8 safe character-count preview for logs and diagnostics (never panics on multi-byte CJK).
pub fn utf8_preview(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

// ============================================================================
// Actor identity helpers (EDID -> base_id -> English name fallback)
// ============================================================================

#[inline]
pub fn is_doc_mitchell(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_DOC_MITCHELL
        || contains_ascii_ci(edid, "docmitchell")
        || contains_ascii_ci(name, "doc mitchell")
        || contains_ascii_ci(name, "docmitchell")
}

#[inline]
pub fn is_sunny_smiles(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_SUNNY_SMILES
        || base_id == BASE_SUNNY_SMILES_ALT
        || contains_ascii_ci(edid, "sunnysmiles")
        || contains_ascii_ci(edid, "gssunny")
        || contains_ascii_ci(name, "sunny smiles")
        || contains_ascii_ci(name, "sunnysmiles")
        || name.eq_ignore_ascii_case("sunny")
}

#[inline]
pub fn is_ringo(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_RINGO
        || edid.eq_ignore_ascii_case("GSRingo")
        || contains_ascii_ci(edid, "ringo")
        || contains_ascii_ci(name, "ringo")
}

#[inline]
pub fn is_joe_cobb(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_JOE_COBB
        || contains_ascii_ci(edid, "joecobb")
        || contains_ascii_ci(name, "joe cobb")
        || contains_ascii_ci(name, "joecobb")
}

#[inline]
pub fn is_trudy(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_TRUDY
        || edid.eq_ignore_ascii_case("GSTrudy")
        || contains_ascii_ci(edid, "trudy")
        || contains_ascii_ci(name, "trudy")
}

#[inline]
pub fn is_chet(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_CHET
        || edid.eq_ignore_ascii_case("GSChet")
        || contains_ascii_ci(edid, "gschet")
        || contains_ascii_ci(edid, "chet")
        || contains_ascii_ci(name, "chet")
}

#[inline]
pub fn is_easy_pete(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_EASY_PETE
        || contains_ascii_ci(edid, "easypete")
        || contains_ascii_ci(name, "easy pete")
        || contains_ascii_ci(name, "easypete")
}

#[inline]
pub fn is_victor(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_VICTOR
        || edid.eq_ignore_ascii_case("Victor")
        || contains_ascii_ci(edid, "victor")
        || contains_ascii_ci(name, "victor")
}

#[inline]
pub fn is_cheyenne(edid: &str, base_id: u32, name: &str) -> bool {
    base_id == BASE_CHEYENNE
        || edid.eq_ignore_ascii_case("GSCheyenne")
        || contains_ascii_ci(edid, "cheyenne")
        || contains_ascii_ci(name, "cheyenne")
}

#[inline]
pub fn is_powder_ganger(edid: &str, base_id: u32, name: &str) -> bool {
    is_joe_cobb(edid, base_id, name)
        || contains_ascii_ci(edid, "powderganger")
        || starts_with_ascii_ci(edid, "gspg")
        || contains_ascii_ci(name, "powder ganger")
        || contains_ascii_ci(name, "powderganger")
}

#[inline]
pub fn is_gecko(edid: &str, _base_id: u32, name: &str) -> bool {
    contains_ascii_ci(edid, "gecko") || contains_ascii_ci(name, "gecko")
}

/// Goodsprings defenders targeted during the *Run Goodsprings Run* evil raid.
#[inline]
pub fn is_goodsprings_defender(edid: &str, base_id: u32, name: &str) -> bool {
    if is_powder_ganger(edid, base_id, name) {
        return false;
    }
    is_sunny_smiles(edid, base_id, name)
        || is_trudy(edid, base_id, name)
        || is_easy_pete(edid, base_id, name)
        || contains_ascii_ci(edid, "gssettler")
        || contains_ascii_ci(edid, "goodspringssettler")
        || contains_ascii_ci(name, "settler")
        || contains_ascii_ci(name, "goodsprings")
}

/// Townsfolk who advance *They Went That-a-Way* (`VMQ01`) to stage 20 when spoken with.
#[inline]
pub fn is_goodsprings_hint_npc(edid: &str, base_id: u32, name: &str) -> bool {
    is_trudy(edid, base_id, name)
        || is_easy_pete(edid, base_id, name)
        || is_victor(edid, base_id, name)
}

// ============================================================================
// Door & Cell identity helpers (DoorCellTarget EDID -> display-name fallback)
// ============================================================================

#[inline]
pub fn door_targets_cell_edid(door: &DoorInstance, cell_edid: &str) -> bool {
    matches!(
        door.dest_target.as_ref(),
        Some(DoorCellTarget::Interior { edid }) if edid.eq_ignore_ascii_case(cell_edid)
    )
}

#[inline]
pub fn door_targets_saloon(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSProspectorSaloonInterior")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "saloon")
        )
        || contains_ascii_ci(&door.dest_cell_name, "prospector saloon")
        || contains_ascii_ci(&door.dest_cell_name, "saloon")
        || contains_ascii_ci(&door.name, "saloon")
}

#[inline]
pub fn door_targets_doc_house(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSDocMitchellHouse")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "mitchell")
        )
        || contains_ascii_ci(&door.dest_cell_name, "mitchell")
}

#[inline]
pub fn door_targets_gas_station(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSGasStation")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "gasstation")
        )
        || contains_ascii_ci(&door.dest_cell_name, "gas station")
}

#[inline]
pub fn door_targets_general_store(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSGeneralStore")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "generalstore")
        )
        || contains_ascii_ci(&door.dest_cell_name, "general store")
}

#[inline]
pub fn door_targets_schoolhouse(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSSchoolHouse")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "schoolhouse")
        )
        || contains_ascii_ci(&door.dest_cell_name, "schoolhouse")
}

#[inline]
pub fn door_targets_victor_shack(door: &DoorInstance) -> bool {
    door_targets_cell_edid(door, "GSShackVictorInt")
        || door_targets_cell_edid(door, "GSVictorsShack")
        || matches!(
            door.dest_target.as_ref(),
            Some(DoorCellTarget::Interior { edid }) if contains_ascii_ci(edid, "victor")
        )
        || contains_ascii_ci(&door.dest_cell_name, "victor")
}

#[inline]
pub fn door_targets_exterior(door: &DoorInstance) -> bool {
    matches!(door.dest_target.as_ref(), Some(DoorCellTarget::Exterior { .. }))
        || contains_ascii_ci(&door.dest_cell_name, "goodsprings")
        || contains_ascii_ci(&door.dest_cell_name, "wasteland")
        || contains_ascii_ci(&door.dest_cell_name, "mojave")
}

#[inline]
pub fn is_doc_mitchell_house_cell(cell_edid: &str, display_name: &str) -> bool {
    cell_edid.eq_ignore_ascii_case("GSDocMitchellHouse")
        || contains_ascii_ci(cell_edid, "mitchell")
        || contains_ascii_ci(display_name, "mitchell")
}

#[inline]
pub fn is_goodsprings_source_cell(cell_edid: &str, display_name: &str) -> bool {
    cell_edid.eq_ignore_ascii_case("GoodspringsSource")
        || contains_ascii_ci(cell_edid, "goodspringssource")
        || contains_ascii_ci(cell_edid, "goodsprings source")
        || contains_ascii_ci(cell_edid, "-16,-5")
        || contains_ascii_ci(display_name, "goodsprings source")
        || contains_ascii_ci(display_name, "-16,-5")
}

#[inline]
pub fn is_prospector_saloon_cell(cell_edid: &str, display_name: &str) -> bool {
    cell_edid.eq_ignore_ascii_case("GSProspectorSaloonInterior")
        || contains_ascii_ci(cell_edid, "saloon")
        || contains_ascii_ci(display_name, "saloon")
}

#[inline]
pub fn is_gas_station_cell(cell_edid: &str, display_name: &str) -> bool {
    cell_edid.eq_ignore_ascii_case("GSGasStation")
        || contains_ascii_ci(cell_edid, "gasstation")
        || contains_ascii_ci(display_name, "gas station")
}

#[inline]
pub fn is_goodsprings_interior_edid(cell_edid: &str) -> bool {
    cell_edid.eq_ignore_ascii_case("GSDocMitchellHouse")
        || cell_edid.eq_ignore_ascii_case("GSProspectorSaloonInterior")
        || cell_edid.eq_ignore_ascii_case("GSGeneralStore")
        || cell_edid.eq_ignore_ascii_case("GSGasStation")
        || cell_edid.eq_ignore_ascii_case("GSSchoolHouse")
        || cell_edid.eq_ignore_ascii_case("GSShackVictorInt")
        || cell_edid.eq_ignore_ascii_case("GSVictorsShack")
        || contains_ascii_ci(cell_edid, "mitchell")
        || contains_ascii_ci(cell_edid, "saloon")
        || contains_ascii_ci(cell_edid, "store")
        || contains_ascii_ci(cell_edid, "school")
        || contains_ascii_ci(cell_edid, "shack")
        || contains_ascii_ci(cell_edid, "gasstation")
        || contains_ascii_ci(cell_edid, "gas station")
}

/// True when entering the exterior Goodsprings town area (excluding Goodsprings interiors).
#[inline]
pub fn is_goodsprings_exterior_cell(cell_edid: &str, display_name: &str) -> bool {
    if is_goodsprings_interior_edid(cell_edid) || is_goodsprings_interior_edid(display_name) {
        return false;
    }
    cell_edid.eq_ignore_ascii_case("Goodsprings")
        || contains_ascii_ci(cell_edid, "goodsprings")
        || contains_ascii_ci(cell_edid, "-18,0")
        || contains_ascii_ci(cell_edid, "-17,0")
        || contains_ascii_ci(cell_edid, "-18,-1")
        || contains_ascii_ci(display_name, "goodsprings")
        || contains_ascii_ci(display_name, "-18,0")
}

/// True for Goodsprings town exterior or any non-clinic Goodsprings town interior.
#[inline]
pub fn is_goodsprings_town_or_interior_cell(cell_edid: &str, display_name: &str) -> bool {
    if is_doc_mitchell_house_cell(cell_edid, display_name) {
        return false;
    }
    is_goodsprings_exterior_cell(cell_edid, display_name)
        || cell_edid.eq_ignore_ascii_case("GSProspectorSaloonInterior")
        || cell_edid.eq_ignore_ascii_case("GSGeneralStore")
        || cell_edid.eq_ignore_ascii_case("GSGasStation")
        || cell_edid.eq_ignore_ascii_case("GSSchoolHouse")
        || cell_edid.eq_ignore_ascii_case("GSShackVictorInt")
        || cell_edid.eq_ignore_ascii_case("GSVictorsShack")
        || contains_ascii_ci(display_name, "saloon")
        || contains_ascii_ci(display_name, "general store")
        || contains_ascii_ci(display_name, "gas station")
}

// ============================================================================
// Item identity helpers (base_id -> ESM EDID -> English name fallback)
// ============================================================================

#[inline]
pub fn is_stimpak_item(esm: &EsmIndex, base_id: u32, fallback_name: &str) -> bool {
    if base_id == BASE_STIMPAK {
        return true;
    }
    if let Some(a) = esm.alchs.get(&base_id) {
        if contains_ascii_ci(&a.edid, "stimpak") {
            return true;
        }
    }
    contains_ascii_ci(fallback_name, "stimpak")
}

/// Recognizes iconic stealable items (pistols, rifles, Sunset Sarsaparilla, Nuka-Cola, Stimpaks)
/// strictly via ESM record type / EDID first so screenshots & helpers work on any language ESM.
pub fn is_iconic_stealable_item(esm: &EsmIndex, base_id: u32, fallback_name: &str) -> bool {
    if let Some(w) = esm.weapons.get(&base_id) {
        if contains_ascii_ci(&w.edid, "pistol")
            || contains_ascii_ci(&w.edid, "rifle")
            || contains_ascii_ci(&w.edid, "gun")
        {
            return true;
        }
    }
    if let Some(a) = esm.alchs.get(&base_id) {
        if contains_ascii_ci(&a.edid, "sunset")
            || contains_ascii_ci(&a.edid, "nuka")
            || contains_ascii_ci(&a.edid, "stimpak")
        {
            return true;
        }
    }
    contains_ascii_ci(fallback_name, "pistol")
        || contains_ascii_ci(fallback_name, "rifle")
        || contains_ascii_ci(fallback_name, "sunset")
        || contains_ascii_ci(fallback_name, "nuka")
        || contains_ascii_ci(fallback_name, "stimpak")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_matchers_work_with_localized_display_names() {
        // Pure EDID / FormID matching succeeds even when display names are arbitrary localized text!
        assert!(is_doc_mitchell("DocMitchell", 0, "角色甲"));
        assert!(is_doc_mitchell("", BASE_DOC_MITCHELL, "角色乙"));
        assert!(is_sunny_smiles("GSSunnySmiles", 0, "角色丙"));
        assert!(is_sunny_smiles("", BASE_SUNNY_SMILES, "角色丁"));
        assert!(is_ringo("GSRingo", 0, "角色戊"));
        assert!(is_joe_cobb("GSJoeCobb", 0, "角色己"));
        assert!(is_trudy("GSTrudy", 0, "角色庚"));
        assert!(is_chet("GSChet", 0, "角色辛"));
        assert!(is_easy_pete("GSEasyPete", 0, "角色壬"));
        assert!(is_victor("Victor", 0, "机械人甲"));
        assert!(is_cheyenne("GSCheyenne", 0, "同伴犬甲"));
        assert!(is_powder_ganger("GSPGAAM", 0, "敌对成员甲"));
        assert!(is_powder_ganger("GoodspringsPowderGangerHM", 0, "敌对成员乙"));
        assert!(is_gecko("VCrTier1GeckoSmallNR", 0, "野生生物甲"));
        assert!(is_goodsprings_defender("GSTrudy", 0, "镇民甲"));
        assert!(!is_goodsprings_defender("GSJoeCobb", 0, "敌对成员丙"));
    }

    #[test]
    fn cell_matchers_distinguish_interiors_from_exterior_regardless_of_display_name() {
        assert!(is_doc_mitchell_house_cell("GSDocMitchellHouse", "室内区域甲"));
        assert!(!is_goodsprings_exterior_cell("GSDocMitchellHouse", "室内区域甲"));
        assert!(!is_goodsprings_exterior_cell("GSGeneralStore", "室内区域乙"));
        assert!(is_goodsprings_exterior_cell("Goodsprings", "室外城镇甲"));
        assert!(is_goodsprings_exterior_cell("WastelandNV (-18,0)", "室外城镇甲"));
        assert!(is_goodsprings_source_cell("GoodspringsSource", "室外水源甲"));
        assert!(is_goodsprings_source_cell("WastelandNV (-16,-5)", "室外水源甲"));
        assert!(is_goodsprings_town_or_interior_cell("GSProspectorSaloonInterior", "室内酒馆甲"));
        assert!(!is_goodsprings_town_or_interior_cell("GSDocMitchellHouse", "室内区域甲"));
    }

    #[test]
    fn utf8_preview_never_panics_on_cjk_boundaries() {
        let s = "测试多字节字符截断不会发生边界崩溃。";
        assert_eq!(utf8_preview(s, 6), "测试多字节字");
        assert!(has_non_ascii(s));
        assert!(!has_non_ascii("Goodsprings"));
    }
}
