//! Rig-local pose blending for guard, stance and swaps.
use ds2_formats::{MorphemeRig, morpheme::LocalPose};
use glam::Quat;

/// Keep the gait's hips and spine attachment point. Rebase the spine after
/// any mirroring, then keep the entire authored subtree together. In particular
/// the head and weapon arm counter-rotate relative to the chest in 1H guard.
pub fn upper_body(rig: &MorphemeRig, base: &mut [LocalPose], overlay: Vec<LocalPose>, weight: f32) {
    overlay_subtree(rig, base, overlay, weight, "Spine")
}

/// Preserve the gait and the other hand while applying a single stance.
pub fn arm_stance(rig: &MorphemeRig, base: &mut [LocalPose], overlay: Vec<LocalPose>, left: bool) {
    overlay_subtree(
        rig,
        base,
        overlay,
        1.,
        if left { "L_Clavicle" } else { "R_Clavicle" },
    )
}

fn overlay_subtree(
    rig: &MorphemeRig,
    base: &mut [LocalPose],
    mut overlay: Vec<LocalPose>,
    weight: f32,
    root: &str,
) {
    let Some(anchor) = rig.bone_names.iter().position(|n| n == root) else {
        return;
    };
    let (Some(gait), Some(layer)) = (rig.world(base), rig.world(&overlay)) else {
        return;
    };
    if let Ok(parent) = usize::try_from(rig.parent_indices[anchor]) {
        overlay[anchor].rotation =
            Quat::from_mat4(&(gait[parent].inverse() * layer[anchor])).normalize();
        overlay[anchor].translation = base[anchor].translation;
    }
    for (index, (local, raised)) in base.iter_mut().zip(overlay).enumerate() {
        let mut bone = index;
        while bone != anchor {
            let Ok(parent) = usize::try_from(rig.parent_indices[bone]) else {
                break;
            };
            bone = parent;
        }
        if bone == anchor {
            *local = local.blend(raised, weight);
        }
    }
}

#[test]
fn stance_preserves_other_hand_and_spine() {
    let mut rig = MorphemeRig::from_bone_names(
        ["Spine", "L_Clavicle", "L_Hand", "R_Clavicle", "R_Hand"]
            .map(String::from)
            .to_vec(),
    );
    rig.parent_indices = vec![-1, 0, 1, 0, 3];
    let mut base = vec![LocalPose::at(glam::Vec3::ZERO); 5];
    let mut overlay = base.clone();
    overlay[0].rotation = Quat::from_rotation_y(0.7);
    overlay[4].rotation = Quat::from_rotation_z(0.4);
    let expected = rig.world(&overlay).unwrap();
    arm_stance(&rig, &mut base, overlay, false);
    let result = rig.world(&base).unwrap();
    assert!(result[4].abs_diff_eq(expected[4], 1e-5));
    for m in &result[..3] {
        assert!(m.abs_diff_eq(glam::Mat4::IDENTITY, 1e-5));
    }
}

#[test]
fn guard_rebases_spine_and_keeps_head_and_arm_counter_rotation() {
    use glam::Vec3;
    let mut rig = MorphemeRig::from_bone_names(
        [
            "Pelvis",
            "Spine",
            "Spine1",
            "Neck",
            "Head",
            "R_Clavicle",
            "R_UpperArm",
            "Leg",
        ]
        .map(String::from)
        .to_vec(),
    );
    rig.parent_indices = vec![-1, 0, 1, 2, 3, 2, 5, 0];
    let mut base = vec![LocalPose::at(Vec3::ZERO); 8];
    let mut layer = base.clone();
    let turn = Quat::from_rotation_y(1.4);
    layer[0].rotation = turn;
    layer[1].rotation = turn.inverse();
    layer[2].rotation = turn;
    layer[4].rotation = turn.inverse();
    layer[5].rotation = turn.inverse();
    layer[7].rotation = turn;
    upper_body(&rig, &mut base, layer, 1.);
    let world = rig.world(&base).unwrap();
    for i in [0, 1, 4, 6, 7] {
        assert!(
            world[i]
                .transform_vector3(Vec3::Z)
                .abs_diff_eq(Vec3::Z, 1e-5)
        );
    }
}

/// Apply the graph filter before the model-space guard correction. The
/// correction must remain last, including when the mask excludes the spine.
pub fn guard_layer_pose(
    base: &[LocalPose],
    layer: Vec<LocalPose>,
    mask: Option<&[f32]>,
) -> Vec<LocalPose> {
    let Some(weights) = mask else { return layer };
    let mut pose = base.to_vec();
    crate::morpheme_runtime::blend_layer(&mut pose, &layer, 1., Some(weights), false);
    pose
}

/// Keep the authored lower body and spine flexion. Remove lateral rotation
/// in model space, then reparent both arms to the corrected chest.
pub fn guard_body(
    rig: &MorphemeRig,
    base: &mut [LocalPose],
    mut layer: Vec<LocalPose>,
    weight: f32,
) {
    let (Some(rest), Some(guard)) = (rig.world(&rig.bind_locals), rig.world(&layer)) else {
        return;
    };
    let mut corrected = guard.clone();
    for (i, name) in rig.bone_names.iter().enumerate() {
        let Ok(parent) = usize::try_from(rig.parent_indices[i]) else {
            continue;
        };
        let target = match name.as_str() {
            "Spine" => {
                let forward = (guard[i] * rest[i].inverse()).z_axis;
                let pitch = (-forward.y).atan2(forward.x.hypot(forward.z));
                glam::Mat4::from_rotation_x(pitch) * rest[i]
            }
            "Spine1" | "Neck" | "Head" => rest[i],
            "L_Clavicle" | "R_Clavicle" => guard[i],
            _ => continue,
        };
        layer[i].rotation = Quat::from_mat4(&(corrected[parent].inverse() * target)).normalize();
        corrected[i] = target;
    }
    for (local, raised) in base.iter_mut().zip(layer) {
        if local.translation != raised.translation || local.rotation != raised.rotation {
            *local = local.blend(raised, weight);
        }
    }
}

#[test]
fn guard_faces_forward_over_idle_walk_and_strafe() {
    use glam::Vec3;
    let mut rig = MorphemeRig::from_bone_names(
        [
            "Pelvis",
            "Spine",
            "Spine1",
            "Neck",
            "Head",
            "R_Clavicle",
            "R_UpperArm",
            "L_Clavicle",
            "L_UpperArm",
        ]
        .map(String::from)
        .to_vec(),
    );
    rig.parent_indices = vec![-1, 0, 1, 2, 3, 2, 5, 2, 7];
    rig.bind_locals = vec![LocalPose::at(Vec3::ZERO); 9];
    rig.bind_locals[1].rotation = Quat::from_rotation_y(std::f32::consts::PI);
    for yaw in [0., 0.45, -0.7] {
        let mut base = rig.bind_locals.clone();
        base[0].rotation = Quat::from_rotation_y(yaw);

        let mut layer = rig.bind_locals.clone();
        layer[2].rotation = Quat::from_rotation_y(1.74);
        layer[4].rotation = Quat::from_rotation_x(0.5);
        let layer = guard_layer_pose(
            &base,
            layer,
            Some(&[0., 0.1, 0.2, 0., 0., 0.5, 1., 0.5, 1.]),
        );
        let guard = rig.world(&layer).unwrap();
        guard_body(&rig, &mut base, layer, 1.);
        let world = rig.world(&base).unwrap();
        for i in [2, 4] {
            let f = (world[i] * rig.inverse_bind().unwrap()[i]).transform_vector3(Vec3::Z);
            assert!(f.dot(Vec3::Z) > 0.99999);
        }
        assert!(world[6].abs_diff_eq(guard[6], 1e-5));
        assert!(world[8].abs_diff_eq(guard[8], 1e-5));
    }
}

#[test]
fn standing_guard_preserves_brace_and_forward_alignment() {
    use glam::Vec3;
    let mut rig = MorphemeRig::from_bone_names(
        ["Root", "Pelvis", "L_Calf", "Spine", "Spine1", "Head"]
            .map(String::from)
            .to_vec(),
    );
    rig.parent_indices = vec![-1, 0, 1, 1, 3, 4];
    rig.bind_locals = vec![LocalPose::at(Vec3::ZERO); 6];
    let mut pose = rig.bind_locals.clone();
    let mut guard = pose.clone();
    guard[1].translation.y = -0.15;
    guard[2].rotation = Quat::from_rotation_x(0.8);
    guard[3].rotation = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.3);
    guard_body(&rig, &mut pose, guard, 1.);
    assert!(pose[1].translation.y < 0.);
    for i in [2, 3] {
        assert!(pose[i].rotation.angle_between(Quat::IDENTITY) > 0.1)
    }
    let world = rig.world(&pose).unwrap();
    for i in [4, 5] {
        assert!(world[i].z_axis.z > 0.99999)
    }
}
