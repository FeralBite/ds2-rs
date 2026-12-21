use ds2_formats::{Flver2, FlverMesh, MorphemeRig};
use glam::{Mat4, Quat, Vec3};

#[derive(Debug, Clone)]
pub(super) struct PartBinding {
    pub slots: Vec<Option<usize>>,
    twists: Vec<Twist>,
}

#[derive(Debug, Clone)]
struct Twist {
    slot: usize,
    segment: usize,
    joint: usize,
    pivot: Vec3,
    axis: Vec3,
}

impl PartBinding {
    pub fn new(rig: &MorphemeRig, part: &Flver2) -> Self {
        let mut slots = rig.palette_indices(part);
        let mut twists = Vec::new();
        if let Some(bind) = rig.world(&rig.bind_locals) {
            for side in ["L", "R"] {
                let index = |suffix: &str| {
                    let name = format!("{side}_{suffix}");
                    rig.bone_names
                        .iter()
                        .position(|n| n.eq_ignore_ascii_case(&name))
                };
                let (Some(clav), Some(upper), Some(fore), Some(hand)) = (
                    index("Clavicle"),
                    index("UpperArm"),
                    index("Forearm"),
                    index("Hand"),
                ) else {
                    continue;
                };
                // The helpers are siblings of the segments they deform. Their
                // FLVER parents alone omit shoulder swing and elbow flexion.
                for (suffix, segment, end, joint) in [
                    ("UpArmTwist", upper, fore, clav),
                    ("ForeTwist", fore, hand, hand),
                ] {
                    let name = format!("{side}{suffix}");
                    let Some(slot) = part.bones.iter().position(|b| b.matches_name(&name)) else {
                        continue;
                    };
                    if rig
                        .bone_names
                        .iter()
                        .any(|n| part.bones[slot].matches_name(n))
                    {
                        continue;
                    }
                    let pivot = bind[segment].w_axis.truncate();
                    let Some(axis) = (bind[end].w_axis.truncate() - pivot).try_normalize() else {
                        continue;
                    };
                    slots[slot] = Some(segment);
                    twists.push(Twist {
                        slot,
                        segment,
                        joint,
                        pivot,
                        axis,
                    });
                }
            }
        }
        Self { slots, twists }
    }

    pub fn palette(&self, delta: &[Mat4]) -> Vec<Mat4> {
        let mut palette: Vec<_> = self
            .slots
            .iter()
            .map(|slot| slot.map_or(Mat4::IDENTITY, |i| delta[i]))
            .collect();
        for t in &self.twists {
            let segment = delta[t.segment];
            // Both deltas act in model bind space. Project their relative
            // rotation onto the bind segment, ignoring all off-axis swing.
            // Halfway toward the clavicle removes half the shoulder roll,
            // halfway toward the hand adds half the wrist pronation.
            let relative = Quat::from_mat4(&segment).conjugate() * Quat::from_mat4(&delta[t.joint]);
            let projection = t.axis * relative.xyz().dot(t.axis);
            let twist = Quat::from_vec4(projection.extend(relative.w));
            if twist.length_squared() > 1e-8 {
                let half = Quat::IDENTITY.slerp(twist.normalize(), 0.5).normalize();
                palette[t.slot] =
                    segment * Mat4::from_rotation_translation(half, t.pivot - half * t.pivot);
            }
        }
        palette
    }
}

// The Imported hood overlaps the tunic but its rim is weighted toward
// Head instead of Neck. Share the tunic deformation within 1 cm of contact,
// fading back to authored weights over the next centimetre.
pub(super) fn match_collar(hood: &mut Flver2, tunic: &Flver2) {
    if hood.bones.is_empty() || tunic.bones.is_empty() {
        return;
    }
    let collar = |b: &ds2_formats::FlverBone| {
        ["Spine1", "L_Clavicle", "R_Clavicle", "Neck"]
            .iter()
            .any(|n| b.matches_name(n))
    };
    let remap: Vec<_> = tunic
        .bones
        .iter()
        .map(|b| hood.bones.iter().position(|h| h.matches_name(&b.name)))
        .collect();
    let mut targets = Vec::new();
    for mesh in &tunic.meshes {
        for v in &mesh.vertices {
            let (ids, w) = mesh.resolve_vertex_skinning(v);
            if ids
                .iter()
                .zip(w)
                .any(|(&i, w)| w > 0. && tunic.bones.get(i as usize).is_some_and(collar))
                && ids
                    .iter()
                    .zip(w)
                    .all(|(&i, w)| w == 0. || remap.get(i as usize).is_some_and(Option::is_some))
            {
                targets.push((
                    v.position,
                    ids.map(|i| remap[i as usize].unwrap_or_default()),
                    w,
                ));
            }
        }
    }
    let rim: Vec<_> = hood.bones.iter().map(collar).collect();
    for mesh in &mut hood.meshes {
        if !mesh.is_dynamic {
            continue;
        }
        for vi in 0..mesh.vertices.len() {
            let v = &mesh.vertices[vi];
            let (ids, w) = mesh.resolve_vertex_skinning(v);
            if ids.iter().any(|&i| usize::from(i) >= rim.len())
                || !ids.iter().zip(w).any(|(&i, w)| w > 0. && rim[i as usize])
            {
                continue;
            }
            let Some((d, other, weights)) = targets
                .iter()
                .map(|&(p, ids, w)| (p.distance_squared(v.position), ids, w))
                .filter(|(d, _, _)| *d < 0.02 * 0.02)
                .min_by(|a, b| a.0.total_cmp(&b.0))
            else {
                continue;
            };
            let t = ((0.02 - d.sqrt()) / 0.01).min(1.);
            let mut mixed = vec![0.; hood.bones.len()];
            for k in 0..4 {
                mixed[ids[k] as usize] += w[k] * (1. - t);
                mixed[other[k]] += weights[k] * t;
            }
            set_weights(mesh, vi, mixed);
        }
    }
}

// The tunic uses upper-arm helpers on the back panel too. Keep the
// torso side on its original clavicle and introduce the corrected helper
// smoothly across the sleeve, reaching full swing at the elbow.
pub(super) fn taper_sleeves(tunic: &mut Flver2) {
    let bind = tunic.compute_bind_pose_matrices();
    for side in ["L", "R"] {
        let index = |suffix: &str| {
            tunic
                .bones
                .iter()
                .position(|b| b.matches_name(&format!("{side}{suffix}")))
        };
        let (Some(clav), Some(arm), Some(fore), Some(twist)) = (
            index("Clavicle"),
            index("UpperArm"),
            index("Forearm"),
            index("UpArmTwist"),
        ) else {
            continue;
        };
        let shoulder = bind[arm].w_axis.x;
        let span = bind[fore].w_axis.x - shoulder;
        if span.abs() < 1e-5 {
            continue;
        }
        for mesh in &mut tunic.meshes {
            for vi in 0..mesh.vertices.len() {
                let v = &mesh.vertices[vi];
                let (ids, w) = mesh.resolve_vertex_skinning(v);
                if !mesh.is_dynamic || !ids.contains(&(twist as u16)) {
                    continue;
                }
                let t = ((v.position.x - shoulder) / span).clamp(0., 1.);
                let mut mixed = vec![0.; tunic.bones.len()];
                for (i, w) in ids.into_iter().zip(w) {
                    mixed[i as usize] += w;
                }
                let transfer = mixed[twist] * (1. - t * t * (3. - 2. * t));
                if transfer > 0. {
                    mixed[clav] += transfer;
                    mixed[twist] -= transfer;
                    set_weights(mesh, vi, mixed);
                }
            }
        }
    }
}

// Keep the four strongest influences in the mesh's own compact index space.
// resolve_vertex_skinning renormalizes the retained weights on upload.
fn set_weights(mesh: &mut FlverMesh, vi: usize, mut mixed: Vec<f32>) {
    let v = &mut mesh.vertices[vi];
    v.bone_weights = [0.; 4];
    v.bone_indices = [0; 4];
    for k in 0..4 {
        let Some((id, &weight)) = mixed.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) else {
            break;
        };
        if weight <= 0. {
            break;
        }
        mixed[id] = 0.;
        let table = &mut mesh.bone_indices;
        let local = if table.is_empty() {
            id
        } else {
            table
                .iter()
                .position(|&b| b == id as i32)
                .unwrap_or_else(|| {
                    table.push(id as i32);
                    table.len() - 1
                })
        };
        v.bone_indices[k] = local as u16;
        v.bone_weights[k] = weight;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds2_formats::{FlverBone, FlverHeader, FlverMesh, FlverVertex, morpheme::LocalPose};

    fn part(names: &[(&str, i16)]) -> Flver2 {
        Flver2 {
            header: FlverHeader {
                big_endian: false,
                version: 0x20010,
                data_offset: 0,
                data_size: 0,
                dummy_count: 0,
                material_count: 0,
                bone_count: names.len() as _,
                mesh_count: 0,
                vertex_buffer_count: 0,
                bounding_min: Vec3::NEG_ONE,
                bounding_max: Vec3::ONE,
            },
            unicode: true,
            dummies: vec![],
            materials: vec![],
            meshes: vec![],
            bones: names
                .iter()
                .map(|&(name, parent_index)| FlverBone {
                    name: name.into(),
                    parent_index,
                    child_index: -1,
                    next_sibling_index: -1,
                    prev_sibling_index: -1,
                    translation: Vec3::ZERO,
                    rotation: Vec3::ZERO,
                    scale: Vec3::ONE,
                })
                .collect(),
        }
    }

    #[test]
    fn sibling_twists_follow_the_segment_and_share_axial_roll() {
        let sleeve = part(&[
            ("R_Clavicle", -1),
            ("R_UpperArm", 0),
            ("R_Forearm", 1),
            ("RUpArmTwist", 0),
            ("R_ForeTwist", 1),
        ]);
        let rig = MorphemeRig {
            bone_names: ["R_Clavicle", "R_UpperArm", "R_Forearm", "R_Hand"]
                .map(String::from)
                .to_vec(),
            parent_indices: vec![-1, 0, 1, 2],
            bind_locals: [Vec3::ZERO, Vec3::X, Vec3::X, Vec3::X]
                .map(LocalPose::at)
                .to_vec(),
            ..Default::default()
        };
        assert_eq!(&rig.palette_indices(&sleeve)[3..], &[Some(0), Some(1)]);
        let binding = PartBinding::new(&rig, &sleeve);
        assert_eq!(
            binding.palette(&[Mat4::IDENTITY; 4]),
            vec![Mat4::IDENTITY; 5]
        );
        let mut pose = rig.bind_locals.clone();
        pose[1].rotation = Quat::from_rotation_z(0.7) * Quat::from_rotation_x(1.);
        pose[2].rotation = Quat::from_rotation_y(1.5);
        pose[3].rotation = Quat::from_rotation_x(-0.8);
        let delta = rig.deltas(&pose, &rig.inverse_bind().unwrap()).unwrap();
        let palette = binding.palette(&delta);
        for (slot, segment, end, roll) in [(3, 1, 2., -0.5), (4, 2, 3., -0.4)] {
            let point = Vec3::X * end;
            assert!(
                palette[slot]
                    .transform_point3(point)
                    .abs_diff_eq(delta[segment].transform_point3(point), 1e-5)
            );
            assert!(palette[slot].transform_vector3(Vec3::Y).abs_diff_eq(
                delta[segment].transform_vector3(Quat::from_rotation_x(roll) * Vec3::Y),
                1e-5
            ));
        }
    }

    #[test]
    fn tunic_keeps_back_on_clavicle_and_elbow_on_twist() {
        let mut tunic = part(&[
            ("R_Clavicle", -1),
            ("R_UpperArm", 0),
            ("R_Forearm", 1),
            ("RUpArmTwist", 0),
        ]);
        tunic.bones[1].translation = Vec3::NEG_X;
        tunic.bones[2].translation = Vec3::NEG_X;
        tunic.meshes.push(FlverMesh {
            is_dynamic: true,
            material_index: 0,
            default_bone_index: 0,
            bone_indices: vec![3],
            vertices: [-0.8, -1.5, -2.]
                .map(|x| FlverVertex {
                    position: Vec3::X * x,
                    bone_weights: [1., 0., 0., 0.],
                    ..Default::default()
                })
                .to_vec(),
            face_sets: vec![],
        });
        taper_sleeves(&mut tunic);
        let mesh = &tunic.meshes[0];
        for (v, expected) in mesh.vertices.iter().zip([0., 0.5, 1.]) {
            let (ids, w) = mesh.resolve_vertex_skinning(v);
            let twist: f32 = ids
                .into_iter()
                .zip(w)
                .filter(|(id, _)| *id == 3)
                .map(|(_, w)| w)
                .sum();
            assert_eq!(twist, expected);
        }
    }

    #[test]
    fn collar_contact_matches_weights_by_name_across_compact_tables() {
        let mut hood = part(&[("Head", -1), ("Spine1", -1), ("Neck", 1)]);
        let mut tunic = part(&[("Spine1", -1), ("Neck", 0)]);
        let mesh = |table, weights| FlverMesh {
            is_dynamic: true,
            material_index: 0,
            default_bone_index: 0,
            bone_indices: table,
            vertices: vec![FlverVertex {
                bone_indices: [0, 1, 0, 0],
                bone_weights: weights,
                ..Default::default()
            }],
            face_sets: vec![],
        };
        hood.meshes.push(mesh(vec![0, 1], [0.5, 0.5, 0., 0.]));
        tunic.meshes.push(mesh(vec![1, 0], [0.25, 0.75, 0., 0.]));
        hood.meshes[0].vertices[0].position = Vec3::X * 0.006;
        match_collar(&mut hood, &tunic);
        let m = &hood.meshes[0];
        assert_eq!(
            m.resolve_vertex_skinning(&m.vertices[0]),
            ([1, 2, 0, 0], [0.75, 0.25, 0., 0.])
        );
    }
}
