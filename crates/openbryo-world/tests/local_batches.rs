use openbryo_formats::{
    math::{Vec2, Vec3},
    nif::{NifAlphaMode, NifFile, NifMesh},
};
use openbryo_world::{scene::build_local_nif_batches, script::ScriptTextures, AlphaMode};

fn triangle(alpha_mode: NifAlphaMode, light: f32) -> NifMesh {
    NifMesh {
        node_name: String::new(),
        positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
        normals: vec![Vec3::Z; 3],
        uvs: vec![Vec2::ZERO; 3],
        colors: vec![[255; 4]; 3],
        indices: vec![0, 1, 2],
        diffuse_texture: Some("shared.dds".into()),
        normal_map: None,
        glow_map: None,
        env_map: None,
        env_mask: None,
        emissive_color: [light; 3],
        specular_color: [0.; 3],
        glossiness: 16.,
        envmap_scale: 0.,
        shader_flags: 0,
        has_glow_map: false,
        is_skin: false,
        alpha_mode,
        double_sided: false,
        use_vertex_colors: false,
        is_skinned: false,
        unlit: false,
        skin_binding: None,
    }
}

#[test]
fn material_ties_keep_first_mesh_order_while_equal_materials_merge() {
    let mut nif = NifFile {
        meshes: vec![
            triangle(NifAlphaMode::AlphaBlend, 0.75),
            triangle(NifAlphaMode::Opaque, 0.),
            triangle(NifAlphaMode::AlphaBlend, 0.25),
            triangle(NifAlphaMode::AlphaBlend, 0.75),
            triangle(NifAlphaMode::AlphaTest(90), 0.),
            triangle(NifAlphaMode::AlphaTest(10), 0.),
        ],
        motion: None,
        prn_bone: None,
        sighting_node: None,
        projectile_node: None,
        shell_casing_node: None,
        has_bhk: false,
        collisions: vec![],
        furniture_markers: vec![],
        particle_emitters: vec![],
        addon_nodes: vec![],
    };
    let scripts = ScriptTextures::default();
    for first in [0.75, 0.25] {
        let (_, batches) = build_local_nif_batches(&nif, &[], &scripts);
        assert_eq!(batches.len(), 5);
        assert_eq!(batches[0].alpha_mode, AlphaMode::Opaque);
        assert_eq!(batches[1].alpha_mode, AlphaMode::AlphaTest(90));
        assert_eq!(batches[2].alpha_mode, AlphaMode::AlphaTest(10));
        assert_eq!(batches[3].material.emissive_color, [first; 3]);
        assert_eq!(batches[4].material.emissive_color, [1. - first; 3]);
        let joined = &batches[if first == 0.75 { 3 } else { 4 }];
        assert_eq!(joined.indices, [0, 1, 2, 3, 4, 5]);
        nif.meshes.swap(0, 2);
    }
}
