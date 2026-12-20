//! WaterBreathing is a boolean value modifier. Both magnitude and duration
//! can be zero on a constant apparel enchantment or a learned ability.
use super::RpgState;
use crate::layer3::{upsert_active_effect, ActiveEffect};
use crate::script::PLAYER_REF_ID;
use openbryo_formats::esm::{EsmIndex, SpellEffectEntry};
use openbryo_formats::factions::ActiveConditionEffect;

pub(crate) const WATER_BREATHING: i32 = 53;
// The engine's reserved script slots already persist and remap both FormIDs.
// (SPEL, slot) -> granting armor for OnEquip, or Player for a direct AddSpell.
const WATER_ABILITY_OWNER: u16 = 0xff2e;

fn is_water_effect(esm: &EsmIndex, id: u32, av: i32) -> bool {
    esm.magic_effects.get(&id).is_some_and(|effect| {
        effect.archetype == 0
            && !effect.is_detrimental()
            && (if av == -1 { effect.actor_value } else { av }) == WATER_BREATHING
    })
}

impl RpgState {
    fn wearing(&self, armor: u32) -> bool {
        self.equipped_armor == Some(armor) && self.item_count(armor) > 0
    }

    fn water_abilities(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.script_ref_locals
            .iter()
            .filter_map(|(&(spell, slot), &owner)| {
                (slot == WATER_ABILITY_OWNER).then_some((spell, owner))
            })
    }

    /// Constant effects for both script queries and breath simulation. Check
    /// ownership live, including between an unequip and the next GameMode tick.
    pub(crate) fn constant_water_effects<'a>(
        &'a self,
        esm: &'a EsmIndex,
    ) -> impl Iterator<Item = ActiveConditionEffect> + 'a {
        let apparel = self
            .equipped_armor
            .and_then(|id| esm.armors.get(&id))
            .filter(|a| a.enchantment_id.is_some() && self.item_count(a.form_id) > 0)
            .and_then(|a| a.enchantment_id)
            .and_then(|id| esm.enchantments.get(&id))
            .filter(|ench| ench.ench_type == 3)
            .into_iter()
            .flat_map(|ench| ench.effects.iter().map(move |e| (ench.form_id, e)));
        let spells = self
            .water_abilities()
            .filter(move |&(_, owner)| {
                owner == PLAYER_REF_ID || (self.wearing(owner) && esm.armors.contains_key(&owner))
            })
            .filter_map(|(spell, _)| esm.spells.get(&spell))
            .flat_map(|spell| {
                spell
                    .effects
                    .iter()
                    .filter(|e| e.duration == 0)
                    .map(move |e| (spell.form_id, e))
            });
        apparel
            .chain(spells)
            .filter(|(_, e)| is_water_effect(esm, e.mgef_id, e.actor_value))
            .map(|(source, e)| ActiveConditionEffect {
                target: PLAYER_REF_ID,
                source,
                effect: e.mgef_id,
            })
    }

    pub fn can_breathe_underwater(&self, esm: &EsmIndex) -> bool {
        self.constant_water_effects(esm).next().is_some()
            || self.active_effects.iter().any(|e| {
                e.remaining_secs > 0.0
                    && !e.is_detrimental
                    && is_water_effect(esm, e.mgef_id, e.actor_value)
            })
    }

    /// Return true only if drowning inflicted damage. WATR contact hazards
    /// remain independent of whether the player can breathe.
    pub fn step_breath(&mut self, esm: &EsmIndex, underwater: bool, dt: f32) -> bool {
        if !underwater || self.can_breathe_underwater(esm) {
            self.breath_secs = (self.breath_secs + 12.0 * dt).min(self.max_breath_secs());
            return false;
        }
        self.breath_secs = (self.breath_secs - dt).max(0.0);
        self.breath_secs <= 0.0 && self.apply_player_damage(8.0 * dt) > 0.0
    }

    pub fn breath_fraction(&self, esm: &EsmIndex) -> Option<f32> {
        let max = self.max_breath_secs().max(1.0);
        (self.breath_secs < max - 0.05 && !self.can_breathe_underwater(esm))
            .then(|| (self.breath_secs / max).clamp(0.0, 1.0))
    }

    /// Positive durations use the same upsert, expiry and save path as other
    /// timed effects. Instant casts cannot create a permanent ability.
    pub(crate) fn apply_water_effect(
        &mut self,
        esm: &EsmIndex,
        source: u32,
        name: &str,
        entry: &SpellEffectEntry,
        ability_owner: Option<u32>,
    ) {
        if !is_water_effect(esm, entry.mgef_id, entry.actor_value) {
            return;
        }
        if entry.duration == 0 {
            if let Some(owner) = ability_owner.filter(|&id| id == PLAYER_REF_ID || self.wearing(id))
            {
                self.script_ref_locals
                    .insert((source, WATER_ABILITY_OWNER), owner);
            }
            return;
        }
        let effect = &esm.magic_effects[&entry.mgef_id];
        upsert_active_effect(
            &mut self.active_effects,
            ActiveEffect {
                source_form_id: source,
                source_name: name.to_owned(),
                mgef_id: entry.mgef_id,
                effect_name: if effect.full_name.is_empty() {
                    effect.edid.clone()
                } else {
                    effect.full_name.clone()
                },
                actor_value: WATER_BREATHING,
                magnitude: entry.magnitude,
                remaining_secs: entry.duration as f32,
                duration_secs: entry.duration as f32,
                is_restore_over_time: false,
                is_detrimental: false,
            },
        );
    }

    pub(crate) fn remove_water_spell(&mut self, esm: &EsmIndex, id: u32, dispel: bool) {
        let matches = |source: u32| {
            source == id
                || (dispel
                    && (id == 0
                        || esm
                            .spells
                            .get(&source)
                            .is_some_and(|s| s.effects.iter().any(|e| e.mgef_id == id))))
        };
        self.script_ref_locals
            .retain(|&(source, slot), _| slot != WATER_ABILITY_OWNER || !matches(source));
        self.active_effects.retain(|e| {
            e.actor_value != WATER_BREATHING
                || !esm.spells.contains_key(&e.source_form_id)
                || !matches(e.source_form_id)
        });
    }

    /// One GameMode owner per item base, even with stacked items, multiple
    /// effects, or repeated OnEquip dispatch before a cleanup tick.
    pub(crate) fn water_ability_armors(&self) -> Vec<u32> {
        let mut owners: Vec<_> = self
            .water_abilities()
            .filter_map(|(_, owner)| (owner != PLAYER_REF_ID).then_some(owner))
            .collect();
        owners.sort_unstable();
        owners.dedup();
        owners
    }

    pub(crate) fn retire_unworn_abilities(&mut self, armor: u32) {
        if !self.wearing(armor) {
            self.script_ref_locals
                .retain(|&(_, slot), owner| slot != WATER_ABILITY_OWNER || *owner != armor);
        }
    }
}
