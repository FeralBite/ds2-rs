use ds2_formats::{Flver2, MorphemeRig};
use glam::{Mat4, Quat, Vec3};

#[derive(Debug, Clone, Default)]
pub(super) struct PartSkin {
    pub slots: Vec<Option<usize>>,
    twists: Vec<Twist>,
    twist_children: Vec<(usize, usize)>,
}

#[derive(Debug, Clone)]
struct Twist {
    slot: usize,
    proximal: usize,
    upper_arm: bool,
    distal: usize,
    pivot: Vec3,
    axis: Vec3,
}

/// Without the cloth simulation, the Imported cape's limb influences drag
/// the fabric across the back during swings. Distribute torso motion from the
/// upper spine to the hem so adjacent rows cannot follow opposing limbs.
pub(super) fn bind_imported_cape(part: &mut Flver2) {
    for i in 0..part.meshes.len() {
        let mesh = &part.meshes[i];
        if !part.materials.get(mesh.material_index).is_some_and(|m| {
            m.name
                .eq_ignore_ascii_case("BD_1100_M_2_Twoside_cloth_cape")
        }) {
            continue;
        }
        let find = |name| part.bones.iter().position(|b| b.matches_name(name));
        let (Some(spine), Some(pelvis)) = (find("Spine1"), find("Pelvis")) else {
            continue;
        };
        let top = part.compute_bind_pose_matrices()[spine].w_axis.y;
        let hem = mesh
            .vertices
            .iter()
            .map(|v| v.position.y)
            .fold(top, f32::min);
        if top <= hem {
            continue;
        }
        let attachments: Vec<_> = part
            .meshes
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .flat_map(|(_, m)| m.vertices.iter().map(|v| v.position))
            .collect();
        let mesh = &mut part.meshes[i];
        let local = |global| {
            mesh.bone_indices
                .iter()
                .position(|&i| i == global)
                .and_then(|i| u16::try_from(i).ok())
        };
        let (Some(upper), Some(lower)) = (local(spine as i32), local(pelvis as i32)) else {
            continue;
        };
        // Keep shared shoulder seams pinned. Diffuse their weights across
        // adjacent triangles to avoid a hard boundary with the free fabric.
        // UV splits duplicate vertices. Give both copies the same neighborhood.
        let keys: Vec<_> = mesh
            .vertices
            .iter()
            .map(|v| (v.position * 10000.).round().as_ivec3())
            .collect();
        let mut neighbors = std::collections::HashMap::new();
        for face in &mesh.face_sets {
            for &[a, b, c] in face.indices.as_chunks::<3>().0 {
                for (x, y) in [(a, b), (b, c), (c, a)] {
                    if let (Some(&a), Some(&b)) = (keys.get(x as usize), keys.get(y as usize)) {
                        neighbors.entry(a).or_insert_with(Vec::new).push(y as usize);
                        neighbors.entry(b).or_insert_with(Vec::new).push(x as usize);
                    }
                }
            }
        }
        let mut free = Vec::new();
        for (j, v) in mesh.vertices.iter_mut().enumerate() {
            if attachments.iter().any(|p| p.abs_diff_eq(v.position, 1e-5)) {
                continue;
            }
            let t = ((v.position.y - hem) / (top - hem)).clamp(0., 1.);
            v.bone_indices = [upper, lower, 0, 0];
            v.bone_weights = [t, 1. - t, 0., 0.];
            if t > 0. && neighbors.contains_key(&keys[j]) {
                free.push(j);
            }
        }
        for _ in 0..12 {
            let previous = mesh.vertices.clone();
            for &j in &free {
                let mut weights = std::collections::BTreeMap::new();
                for &k in &neighbors[&keys[j]] {
                    let v = previous[k];
                    for (id, w) in v.bone_indices.into_iter().zip(v.bone_weights) {
                        if w > 0. {
                            *weights.entry(id).or_insert(0f32) += w;
                        }
                    }
                }
                let mut weights: Vec<_> = weights.into_iter().collect();
                weights.sort_by(|a, b| b.1.total_cmp(&a.1));
                weights.truncate(4);
                let sum: f32 = weights.iter().map(|(_, w)| w).sum();
                if sum > 0. {
                    let v = &mut mesh.vertices[j];
                    v.bone_weights = [0.; 4];
                    for (k, (id, w)) in weights.into_iter().enumerate() {
                        v.bone_indices[k] = id;
                        v.bone_weights[k] = w / sum;
                    }
                }
            }
        }
    }
}

/// Coincident vertices on the Imported manchette's elbow use different
/// weights across material boundaries. Match by global bone, since each
/// submesh has its own compact palette.
pub(super) fn weld_manchette_weights(part: &mut Flver2) {
    let mut seams = std::collections::HashMap::new();
    for mesh in &mut part.meshes {
        if !part
            .materials
            .get(mesh.material_index)
            .is_some_and(|m| m.name.to_ascii_lowercase().starts_with("am_1100_m"))
        {
            continue;
        }
        for i in 0..mesh.vertices.len() {
            let v = &mesh.vertices[i];
            let (ids, weights) = mesh.resolve_vertex_skinning(v);
            let mut order = [0, 1, 2, 3];
            order.sort_by_key(|&j| ids[j]);
            let key = (
                (v.position * 10000.).round().as_ivec3(),
                order.map(|j| ids[j]),
            );
            let shared = seams
                .entry(key)
                .or_insert_with(|| order.map(|j| weights[j]));
            if *shared != order.map(|j| weights[j]) {
                for (j, w) in order.into_iter().zip(*shared) {
                    mesh.vertices[i].bone_weights[j] = w;
                }
            }
        }
    }
}

impl PartSkin {
    pub fn new(part: &Flver2, rig: &MorphemeRig) -> Self {
        let slots = rig.palette_indices(part);
        let rest = part.compute_bind_pose_matrices();
        let twists: Vec<_> = part
            .bones
            .iter()
            .enumerate()
            .filter_map(|(slot, b)| {
                let (start, end, clavicle) = match b.name.as_str() {
                    "L_ForeTwist" => ("L_Forearm", "L_Hand", None),
                    "R_ForeTwist" => ("R_Forearm", "R_Hand", None),
                    "LUpArmTwist" => ("L_UpperArm", "L_Forearm", Some("L_Clavicle")),
                    "RUpArmTwist" => ("R_UpperArm", "R_Forearm", Some("R_Clavicle")),
                    _ => return None,
                };
                if rig.bone_names.iter().any(|n| b.matches_name(n)) {
                    return None;
                }
                // Helpers are siblings of their driven bones. Ancestor fallback
                // would leave the sleeve behind when the shoulder or elbow bends.
                let position = |name| {
                    part.bones
                        .iter()
                        .position(|b| b.matches_name(name))
                        .map(|i| rest[i].w_axis.truncate())
                };
                let driver = |name| rig.bone_names.iter().position(|n| n == name);
                let pivot = position(start)?;
                let axis = (position(end)? - pivot).try_normalize()?;
                Some(Twist {
                    slot,
                    proximal: driver(clavicle.unwrap_or(start))?,
                    distal: driver(if clavicle.is_some() { start } else { end })?,
                    upper_arm: clavicle.is_some(),
                    pivot,
                    axis,
                })
            })
            .collect();
        // Rig slots already share the nearest animated ancestor's delta. A
        // procedural helper changes that delta after lookup, so its unmapped
        // descendants must copy the final helper transform instead.
        let mut twist_children = Vec::new();
        if !twists.is_empty() {
            for child in 0..slots.len() {
                let mut i = child;
                for _ in 0..slots.len() {
                    if twists.iter().any(|t| t.slot == i) {
                        if i != child {
                            twist_children.push((child, i));
                        }
                        break;
                    }
                    let bone = &part.bones[i];
                    let parent = bone.parent_index as usize;
                    if parent >= slots.len()
                        || slots[i] != slots[parent]
                        || slots[i].is_some_and(|r| bone.matches_name(&rig.bone_names[r]))
                    {
                        break;
                    }
                    i = parent;
                }
            }
        }
        Self {
            slots,
            twists,
            twist_children,
        }
    }

    pub fn palette(&self, delta: &[Mat4]) -> Vec<Mat4> {
        let mut result: Vec<_> = self
            .slots
            .iter()
            .map(|s| s.map_or(Mat4::IDENTITY, |i| delta[i]))
            .collect();
        for t in &self.twists {
            let base = delta[if t.upper_arm { t.distal } else { t.proximal }];
            result[t.slot] = base;
            // Relative rotation in bind space. Project away wrist/shoulder flexion
            // before sharing half the axial rotation with the helper.
            let relative =
                Quat::from_mat4(&delta[t.proximal]).inverse() * Quat::from_mat4(&delta[t.distal]);
            let axial = relative.xyz().dot(t.axis);
            if axial * axial + relative.w * relative.w < 1e-8 {
                continue;
            }
            let half = axial.atan2(relative.w);
            let angle = if relative.w < 0. {
                half - std::f32::consts::PI.copysign(half)
            } else {
                half
            };
            let q = Quat::from_axis_angle(t.axis, if t.upper_arm { -angle } else { angle });
            result[t.slot] = base * Mat4::from_rotation_translation(q, t.pivot - q * t.pivot);
        }
        for &(child, helper) in &self.twist_children {
            result[child] = result[helper];
        }
        result
    }
}

#[test]
fn twist_shares_roll_without_bending_the_segment() {
    let pivot = Vec3::Y;
    let skin = PartSkin {
        slots: vec![Some(0)],
        twist_children: vec![],
        twists: vec![Twist {
            slot: 0,
            proximal: 0,
            upper_arm: false,
            distal: 1,
            pivot,
            axis: Vec3::X,
        }],
    };
    let base = Mat4::from_rotation_y(0.6);
    let end = base * Mat4::from_rotation_z(1.4) * Mat4::from_rotation_x(1.);
    let m = skin.palette(&[base, end])[0];
    assert!(
        m.transform_point3(pivot + Vec3::X)
            .abs_diff_eq(base.transform_point3(pivot + Vec3::X), 1e-5)
    );
    assert!(m.transform_vector3(Vec3::Y).abs_diff_eq(
        (base * Mat4::from_rotation_x(0.5)).transform_vector3(Vec3::Y),
        1e-5
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds2_formats::{FlverBone, FlverHeader, FlverMaterial, FlverMesh};
    fn test_bone(name: &str, parent_index: i16, translation: Vec3) -> FlverBone {
        FlverBone {
            name: name.to_owned(),
            parent_index,
            child_index: -1,
            next_sibling_index: -1,
            prev_sibling_index: -1,
            translation,
            rotation: Vec3::ZERO,
            scale: Vec3::ONE,
        }
    }
    fn arm_part() -> Flver2 {
        Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 0,
                material_count: 0,
                bone_count: 9,
                mesh_count: 0,
                vertex_buffer_count: 0,
                bounding_min: Vec3::NEG_ONE,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![],
            materials: vec![],
            bones: vec![
                test_bone("R_Clavicle", -1, Vec3::ZERO),
                test_bone("R_UpperArm", 0, Vec3::Y),
                test_bone("R_Forearm", 1, Vec3::X),
                test_bone("R_Hand", 2, Vec3::X),
                test_bone("RUpArmTwist", 0, Vec3::Y),
                test_bone("R_ForeTwist", 1, Vec3::X),
                test_bone("Pelvis", -1, Vec3::ZERO),
                test_bone("L_Thigh", 6, Vec3::NEG_Y),
                test_bone("Spine1", 6, Vec3::Y),
            ],
            meshes: vec![],
        }
    }

    #[test]
    fn unmapped_cloth_inherits_spine_motion_through_sparse_tracks() {
        use ds2_formats::{NsaAnimationClip, NsaBoneTrack, morpheme::LocalPose};
        let mut part = arm_part();
        part.bones = vec![
            test_bone("Pelvis", -1, Vec3::Y),
            test_bone("Spine", 0, Vec3::Y),
            test_bone("Hem", 3, Vec3::NEG_Y),
            test_bone("Cloth", 1, Vec3::Z),
        ];
        part.header.bone_count = part.bones.len() as _;
        let rig = MorphemeRig {
            bone_names: vec!["Pelvis".into(), "Spine".into()],
            parent_indices: vec![-1, 0],
            bind_locals: vec![LocalPose::at(Vec3::Y); 2],
            ..Default::default()
        };
        let rotation = Quat::from_rotation_y(0.8);
        let clip = NsaAnimationClip {
            name: "pose".into(),
            clip_id: None,
            duration: 1.,
            sample_frequency: 1.,
            rig_bone_count: 2,
            root_motion: vec![],
            tracks: vec![
                NsaBoneTrack {
                    bone_index: 0,
                    translations: vec![Vec3::X],
                    rotations: vec![],
                },
                NsaBoneTrack {
                    bone_index: 1,
                    translations: vec![],
                    rotations: vec![rotation],
                },
            ],
        };
        let pose = rig.sample_pose(None, &clip, 0., false);
        let delta = rig.deltas(&pose, &rig.inverse_bind().unwrap()).unwrap();
        let palette = PartSkin::new(&part, &rig).palette(&delta);
        let rest = part.compute_bind_pose_matrices();
        let spine = Mat4::from_rotation_translation(rotation, Vec3::X + Vec3::Y);
        for i in [2, 3] {
            assert_eq!(palette[i], palette[1]);
            let offset = rest[1].inverse() * rest[i];
            assert!((palette[i] * rest[i]).abs_diff_eq(spine * offset, 1e-6));
        }
    }

    #[test]
    fn sibling_helpers_follow_full_swing_and_half_roll() {
        let mut part = arm_part();
        part.bones.push(test_bone("Cuff", 5, Vec3::Y));
        part.bones.push(test_bone("Tassel", 9, Vec3::Z));
        part.header.bone_count = part.bones.len() as i32;
        let rig =
            MorphemeRig::from_bone_names(part.bones[..4].iter().map(|b| b.name.clone()).collect());
        let skin = PartSkin::new(&part, &rig);
        assert_eq!(&skin.slots[4..6], &[Some(0), Some(1)]);
        let clavicle = Mat4::from_rotation_y(0.7);
        let swing = clavicle * Mat4::from_rotation_z(1.2);
        let upper = swing * Mat4::from_rotation_x(-1.);
        let fore = upper * Mat4::from_rotation_z(-1.4);
        let hand = fore * Mat4::from_rotation_x(0.8);
        let palette = skin.palette(&[clavicle, upper, fore, hand]);
        assert_eq!(palette[9], palette[5]);
        assert_eq!(palette[10], palette[5]);
        for (slot, base, pivot, expected) in [
            (4, upper, Vec3::Y, swing * Mat4::from_rotation_x(-0.5)),
            (
                5,
                fore,
                Vec3::Y + Vec3::X,
                fore * Mat4::from_rotation_x(0.4),
            ),
        ] {
            let helper = palette[slot];
            for p in [pivot, pivot + Vec3::X] {
                assert!(
                    helper
                        .transform_point3(p)
                        .abs_diff_eq(base.transform_point3(p), 1e-5)
                );
            }
            assert!(
                helper
                    .transform_vector3(Vec3::Y)
                    .abs_diff_eq(expected.transform_vector3(Vec3::Y), 1e-5)
            );
        }
    }

    #[test]
    fn cape_anchors_do_not_change_sleeve_slots() {
        let mut part = arm_part();
        for name in [
            "BD_1100_M_2_Twoside_cloth_cape",
            "BD_1100_M_1_Twoside_cloth_sode",
        ] {
            part.meshes.push(FlverMesh {
                is_dynamic: true,
                material_index: part.materials.len(),
                default_bone_index: -1,
                bone_indices: vec![4, 5, 6, 7, 8],
                vertices: [0., 0.5, 1.]
                    .map(|y| ds2_formats::FlverVertex {
                        position: Vec3::Y * y
                            + if part.meshes.is_empty() || y == 1. {
                                Vec3::ZERO
                            } else {
                                Vec3::X
                            },
                        bone_weights: [1., 0., 0., 0.],
                        ..Default::default()
                    })
                    .to_vec(),
                face_sets: vec![ds2_formats::FlverFaceSet {
                    flags: 0,
                    triangle_strip: false,
                    cull_backfaces: false,
                    indices: vec![0, 1, 2],
                }],
            });
            part.materials.push(FlverMaterial {
                display_mask: None,
                name: name.into(),
                mtd_path: String::new(),
                flags: 0,
                textures: vec![],
            });
        }
        bind_imported_cape(&mut part);
        let cape = &part.meshes[0];
        assert_eq!(
            cape.resolve_vertex_skinning(&cape.vertices[1]).0,
            [4, 6, 0, 0]
        );
        assert_eq!(cape.vertices[2], part.meshes[1].vertices[2]);
        assert_eq!(cape.vertices[1].bone_weights, [0.5, 0.5, 0., 0.]);
        assert_eq!(part.meshes[1].bone_indices, [4, 5, 6, 7, 8]);
    }
}
