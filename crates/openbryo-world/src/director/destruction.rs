//! Shared damage path for live impacts, scripted DamageObject and DSTD self damage.
use super::*;
use openbryo_formats::esm::DestructionStage;

/// Apply one hit and return the single stage reached. A large hit can skip rows,
/// but a Cap Damage row consumes the remaining damage of this hit. DSTD's model
/// byte is independent of GetDestructionStage, which counts from one after intact.
pub(crate) fn damage(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    id: u32,
    base: u32,
    amount: f32,
    internal: bool,
) -> Option<u8> {
    if id == 0
        || base == 0
        || !amount.is_finite()
        || amount <= 0.0
        || !rpg.is_ref_enabled(esm, id)
        || rpg.picked_up_refs.contains(&id)
        || esm.destruction_refs.get(&id).is_some_and(|r| r.base_id != base)
    {
        return None;
    }
    let profile = esm.destruction_profile(base)?;
    let (applied, old) = rpg.destruction_stages.get(&id).copied().unwrap_or_default();
    let previous = old.checked_sub(1).and_then(|i| profile.stages.get(i as usize));
    if !applied.is_finite()
        || applied < 0.0
        || applied >= profile.health as f32
        || old as usize >= profile.stages.len()
        || previous.is_some_and(|s| s.flags & DestructionStage::DISABLE != 0)
        || (rpg.destroyed_refs.contains(&id)
            && !(internal
                && previous
                    .is_some_and(|s| s.flags & DestructionStage::DESTROY != 0 && s.self_damage_per_second > 0)))
    {
        return None;
    }
    let mut loss = (applied + amount).min(profile.health as f32);
    let mut stage = old;
    for row in &profile.stages[old as usize..] {
        let threshold = (f64::from(profile.health) * f64::from(100 - row.health_percent) / 100.0) as f32;
        if loss < threshold {
            break;
        }
        stage = row.index + 1;
        if row.flags & DestructionStage::CAP_DAMAGE != 0 {
            loss = threshold.max(applied);
            break;
        }
    }
    rpg.destruction_stages.insert(id, (loss, stage));
    if stage == old {
        return None;
    }
    let row = &profile.stages[stage as usize - 1];
    if row.flags & DestructionStage::DESTROY != 0 {
        rpg.destroyed_refs.insert(id);
    }
    if row.flags & DestructionStage::DISABLE != 0 {
        rpg.set_ref_enabled(esm, id, false);
    }
    std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut().destruction_stages.insert(id, stage);
    Some(stage)
}

/// A saved id alone is not evidence that the reference is currently loaded.
pub(super) fn loaded_base(id: u32, scene: &Scene, esm: &EsmIndex, runtimes: &[ActorRuntime]) -> Option<u32> {
    scene
        .activators
        .iter()
        .find(|a| a.form_id == id)
        .map(|a| a.base_id)
        .or_else(|| scene.containers.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| scene.terminals.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| scene.world_items.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| scene.furniture.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| scene.swing_doors.iter().find(|a| a.refr_form_id == id).map(|a| a.base_id))
        .or_else(|| {
            scene.doors.iter().find(|a| a.form_id == id)?;
            esm.door_bases.get(&id).copied().or_else(|| esm.destruction_refs.get(&id).map(|r| r.base_id))
        })
        .or_else(|| scene.target_bottles.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| scene.triggers.iter().find(|a| a.form_id == id).map(|a| a.base_id))
        .or_else(|| {
            scene
                .actors
                .iter()
                .zip(runtimes)
                .find(|(a, rt)| a.form_id == id && rt.is_alive_active())
                .map(|(a, _)| a.base_id)
        })
        .or_else(|| {
            scene
                .markers
                .iter()
                .find(|a| a.form_id == id)
                .and_then(|_| esm.destruction_refs.get(&id))
                .map(|a| a.base_id)
        })
}

impl ScriptDirector {
    /// Only the live row's rate contributes. Saving the accumulated loss and
    /// current stage is sufficient to resume without an independent timer.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn step_destruction(
        &mut self,
        dt: f32,
        hour: f32,
        player_pos: Vec3,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        radiant: &mut RadiantAiState,
        runtimes: &mut [ActorRuntime],
        out: &mut DirectorTickOutput,
    ) {
        if !(dt.is_finite() && dt > 0.0) || rpg.destruction_stages.is_empty() {
            return;
        }
        let mut active: Vec<_> = rpg
            .destruction_stages
            .iter()
            .filter_map(|(&id, &(_, stage))| {
                let idx = stage.checked_sub(1)? as usize;
                let placed = esm.destruction_refs.get(&id);
                if let Some(r) = placed {
                    // Avoid rescanning a scene for finished and inert saved objects.
                    let p = esm.destruction_profile(r.base_id)?;
                    if idx + 1 >= p.stages.len() || p.stages[idx].self_damage_per_second == 0 { return None; }
                }
                let base = loaded_base(id, scene, esm, runtimes).or_else(|| {
                    // Persistent movable statics need not be interactive entries.
                    let r = placed?;
                    scene.collider.raw_triangles().iter().any(|t| t.refr_form_id == id).then_some(r.base_id)
                })?;
                let profile = esm.destruction_profile(base)?;
                let rate = profile.stages.get(idx)?.self_damage_per_second;
                (rate > 0 && idx + 1 < profile.stages.len()).then_some((id, base, stage, rate))
            })
            .collect();
        active.sort_unstable_by_key(|a| a.0);
        for (id, base, stage, rate) in active {
            // An earlier callback can clear, disable or advance another object.
            if rpg.destruction_stages.get(&id).map(|s| s.1) != Some(stage) {
                continue;
            }
            if let Some(next) = damage(esm, rpg, id, base, dt * rate as f32, true) {
                out.merge(self.on_destruction_stage_change(
                    id, base, next, scene, esm, rpg, radiant, runtimes, player_pos, hour,
                ));
            }
        }
    }
}
