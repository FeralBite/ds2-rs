use ds2_formats::Flver2;
use ds2_render::BonePaletteUniform;
use glam::{Mat4, Quat, Vec3, Vec4};

/// CPU mirror of vs_main using the actual packed uniform, in character space.
fn gpu_point(p: &BonePaletteUniform, pos: Vec3, ids: [usize; 4], w: [f32; 4]) -> Vec3 {
    let ids = ids.map(|i| i.min(p.bones.len() - 1));
    let major = (1..4).fold(0, |a, b| if w[b] > w[a] { b } else { a });
    let anchor = Vec4::from_array(p.rigid[ids[major]][0]);
    let mut real = Vec4::ZERO;
    let mut dual = Vec4::ZERO;
    let mut linear = Mat4::ZERO;
    let mut rigid = true;
    for (i, weight) in ids.into_iter().zip(w) {
        if weight <= 0. {
            continue;
        }
        linear += Mat4::from_cols_array_2d(&p.bones[i]) * weight;
        let [q, d] = p.rigid[i].map(Vec4::from_array);
        rigid &= q.length_squared() > 0.5;
        let signed = if anchor.dot(q) < 0. { -weight } else { weight };
        real += q * signed;
        dual += d * signed;
    }
    if !rigid || w[0] == 1. {
        return linear.transform_point3(pos);
    }
    let scale = real.length_recip();
    let q = Quat::from_vec4(real * scale);
    q * pos + 2. * (Quat::from_vec4(dual * scale) * q.conjugate()).xyz()
}

pub(super) fn report(part: &Flver2, rest: &[Mat4], palette: &[Mat4], leg: bool) {
    let packed = BonePaletteUniform::from_matrices(palette);
    let mut worst = [None; 2];
    let mut invalid = 0;
    let (mut min, mut max) = (1f32, 0f32);
    for mesh in &part.meshes {
        for v in &mesh.vertices {
            let (ids, w) = mesh.resolve_vertex_skinning(v);
            let ids = ids.map(usize::from);
            if ids.iter().any(|&i| i >= rest.len())
                || (w.iter().sum::<f32>() - 1.).abs() > 1e-5
                || v.bone_weights.iter().any(|&x| !x.is_finite() || x < 0.)
            {
                invalid += 1;
                continue;
            }
            min = w.into_iter().fold(min, f32::min);
            max = w.into_iter().fold(max, f32::max);
            let mut m = Mat4::ZERO;
            let mut sample = false;
            for (i, weight) in ids.into_iter().zip(w) {
                m += palette[i] * weight;
                let name = &part.bones[i].name;
                sample |= if leg {
                    name == "LCalfTwist"
                        && (0.2..0.4).contains(&v.position.y)
                        && weight > 0.4
                        && weight < 0.6
                } else {
                    name.contains("Fore") && weight > 0.
                };
            }
            let det = m.determinant();
            for slot in worst.iter_mut().take(1 + usize::from(sample)) {
                if slot.is_none_or(|(old, _, _, _)| det < old) {
                    *slot = Some((det, v.position, ids, w));
                }
            }
        }
    }
    println!("mesh.bone_indices remap invalid={invalid} weights min={min} max={max}");
    for (label, entry) in [
        "linear_blend_min_det",
        if leg {
            "shin_linear_min_det"
        } else {
            "forearm_linear_min_det"
        },
    ]
    .into_iter()
    .zip(worst)
    {
        let Some((det, pos, ids, w)) = entry else {
            continue;
        };
        let mut influences: Vec<_> = ids.into_iter().zip(w).filter(|x| x.1 > 0.).collect();
        influences.sort_by(|a, b| b.1.total_cmp(&a.1));
        let names = influences
            .iter()
            .map(|&(i, w)| {
                format!(
                    "{}:{w:.4}@{:.3}",
                    part.bones[i].name,
                    rest[i].w_axis.truncate()
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let gpu = gpu_point(&packed, pos, ids, w);
        let point = |i: usize| palette[i].transform_point3(rest[i].w_axis.truncate());
        let mut nearest = f32::INFINITY;
        for (i, b) in part.bones.iter().enumerate() {
            let parent = b.parent_index as usize;
            if parent >= rest.len() || b.name.contains("Twist") {
                continue;
            }
            let start = point(parent);
            let axis = point(i) - start;
            if axis.length_squared() < 1e-8 {
                continue;
            }
            let t = ((gpu - start).dot(axis) / axis.length_squared()).clamp(0., 1.);
            nearest = nearest.min(gpu.distance(start + axis * t));
        }
        println!("{label}={det} bind={pos:.4} {names} gpu={gpu:.4} nearest_segment={nearest:.5}m");
    }
}

#[test]
fn packed_blend_rotates_about_translated_pivot() {
    let pivot = Vec3::new(1., 2., 3.);
    let q = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let m = Mat4::from_rotation_translation(q, pivot - q * pivot);
    let p = BonePaletteUniform::from_matrices(&[Mat4::IDENTITY, m]);
    let point = gpu_point(&p, pivot + Vec3::X, [0, 1, 0, 0], [0.5, 0.5, 0., 0.]);
    assert!(point.abs_diff_eq(pivot + (Vec3::X + Vec3::Y).normalize(), 1e-5));
}

#[test]
#[ignore = "requires local DS2_GAME_DIR retail armor and animations"]
fn audit_arm_edges() {
    let dir = crate::resolve_game_dir(std::env::var_os("DS2_GAME_DIR")).unwrap();
    let (vfs, _) = crate::mount_vfs_with_mods(&dir).unwrap();
    let assets = super::load_player_assets(&vfs).unwrap();
    let rig = assets.rig.as_ref().unwrap();
    for stem in ["bd_1100_m", "am_1100_m"] {
        let (pi, (_, part)) = assets
            .parts
            .iter()
            .enumerate()
            .find(|(_, (name, _))| name.contains(stem))
            .unwrap();
        if stem == "am_1100_m" {
            // The elbow is split across two materials with distinct local palettes.
            let seam = |mesh: usize, vertex: usize| {
                let mesh = &part.meshes[mesh];
                let v = &mesh.vertices[vertex];
                let (ids, weights) = mesh.resolve_vertex_skinning(v);
                let mut influences = ids.into_iter().zip(weights).collect::<Vec<_>>();
                influences.sort_by_key(|&(id, _)| id);
                (v.position, influences)
            };
            let (p, a) = seam(1, 7);
            let (q, b) = seam(2, 13);
            assert!(p.abs_diff_eq(q, 1e-4));
            for ((i, x), (j, y)) in a.into_iter().zip(b) {
                assert_eq!(i, j);
                assert!((x - y).abs() < 1e-6);
            }
        }
        let slots = rig.palette_indices(part);
        let rest = part.compute_bind_pose_matrices();
        for id in [46, 389] {
            let key = &assets.clips_by_id[&id];
            let mut worst = vec![(0f32, 0, 0, 0.); part.meshes.len()];
            for frame in 0..=(assets.clips[key].duration * 60.).ceil() as usize {
                let time = frame as f32 / 60.;
                let (_, palettes, _) = assets.evaluate_pose_mode(Some(key), time, id == 46);
                let packed = BonePaletteUniform::from_matrices(&palettes[pi]);
                for (m, mesh) in part.meshes.iter().enumerate() {
                    let points: Vec<_> = mesh
                        .vertices
                        .iter()
                        .map(|v| {
                            let (ids, w) = mesh.resolve_vertex_skinning(v);
                            let ids = ids.map(usize::from);
                            assert!(
                                ids.iter()
                                    .all(|&i| i < rest.len() && i < packed.bones.len())
                            );
                            gpu_point(&packed, v.position, ids, w)
                        })
                        .collect();
                    for tri in mesh
                        .face_sets
                        .iter()
                        .flat_map(|f| f.indices.as_chunks::<3>().0)
                    {
                        for j in 0..3 {
                            let a = tri[j] as usize;
                            let b = tri[(j + 1) % 3] as usize;
                            let stretch = points[a].distance(points[b])
                                - mesh.vertices[a]
                                    .position
                                    .distance(mesh.vertices[b].position);
                            if stretch > worst[m].0 {
                                worst[m] = (stretch, a, b, time);
                            }
                        }
                    }
                }
            }
            for (m, (stretch, a, b, time)) in worst.into_iter().enumerate() {
                println!("{stem} {id} mesh {m} t={time} stretch={stretch} edge {a}-{b}");
                let mesh = &part.meshes[m];
                let (_, palettes, _) = assets.evaluate_pose_mode(Some(key), time, id == 46);
                for vi in [a, b].into_iter().chain((m == 9).then_some(53)) {
                    let v = mesh.vertices[vi];
                    println!("vertex {vi} {:?}", v.position);
                    let (ids, w) = mesh.resolve_vertex_skinning(&v);
                    for (i, w) in ids
                        .map(usize::from)
                        .into_iter()
                        .zip(w)
                        .filter(|(_, w)| *w > 0.)
                    {
                        let mut parent = i;
                        let mut chain = vec![];
                        while let Some(bone) = part.bones.get(parent) {
                            chain.push(format!("{}({:?})", bone.name, slots[parent]));
                            parent = bone.parent_index as usize;
                        }
                        println!(
                            "{w} {} world {:?}",
                            chain.join("/"),
                            (palettes[pi][i] * rest[i]).to_cols_array()
                        );
                    }
                }
            }
        }
    }
}
