//! Direct hits on placed geometry. Actor and bottle hits are handled by the
//! combat system before the surface can be selected.
use super::{
    ActorRuntime, DirectorTickOutput, EsmIndex, RadiantAiState, RpgState, Scene, ScriptDirector,
    Vec3,
};
use crate::layer3::ObjectHit;

impl ScriptDirector {
    #[allow(clippy::too_many_arguments)]
    pub fn on_object_hit(
        &mut self,
        hit: ObjectHit,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        ai: &mut RadiantAiState,
        actors: &mut [ActorRuntime],
        player_pos: Vec3,
        hour: f32,
    ) -> DirectorTickOutput {
        let id = hit.reference;
        if id == 0
            || hit.attacker == 0
            || !hit.damage.is_finite()
            || hit.damage <= 0.
            || scene.collider.is_ref_disabled(id)
            || rpg.destroyed_refs.contains(&id)
            || rpg.picked_up_refs.contains(&id)
            || !rpg.is_ref_enabled(esm, id)
        {
            return DirectorTickOutput::default();
        }
        // The ray identified a placement, not a particular mesh. Placements
        // with the same base can own independent stages and script variables.
        let base = esm
            .destruction_refs
            .get(&id)
            .map(|r| r.base_id)
            .or_else(|| {
                scene
                    .activators
                    .iter()
                    .find(|a| a.form_id == id)
                    .map(|a| a.base_id)
            })
            .or_else(|| {
                scene
                    .containers
                    .iter()
                    .find(|a| a.form_id == id)
                    .map(|a| a.base_id)
            })
            .or_else(|| {
                scene
                    .world_items
                    .iter()
                    .find(|a| a.form_id == id)
                    .map(|a| a.base_id)
            });
        let Some(base) = base else {
            return DirectorTickOutput::default();
        };
        let mut out = self.on_hit(
            id,
            base,
            hit.attacker,
            hit.weapon,
            scene,
            esm,
            rpg,
            ai,
            actors,
            player_pos,
            hour,
        );
        if esm.destruction_profile(base).is_some()
            && !rpg.destroyed_refs.contains(&id)
            && rpg.is_ref_enabled(esm, id)
        {
            out.merge(self.on_destruction_damage(
                id, base, hit.damage, scene, esm, rpg, ai, actors, player_pos, hour,
            ));
        }
        out
    }
}
