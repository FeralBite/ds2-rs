//! Rig-local upper body overlays for guard, stance and swaps.
use ds2_formats::{MorphemeRig, morpheme::LocalPose};
use glam::Quat;

/// Keep the gait's hips and spine attachment point. Rebase the spine after
/// any mirroring, then keep the entire authored subtree together. In particular
/// the head and weapon arm counter-rotate relative to the chest in 1H guard.
pub fn upper_body(
    rig: &MorphemeRig,
    base: &mut [LocalPose],
    mut overlay: Vec<LocalPose>,
    weight: f32,
) {
    let Some(spine) = rig.bone_names.iter().position(|n| n == "Spine") else {
        return;
    };
    let (Some(gait), Some(layer)) = (rig.world(base), rig.world(&overlay)) else {
        return;
    };
    if let Ok(parent) = usize::try_from(rig.parent_indices[spine]) {
        overlay[spine].rotation =
            Quat::from_mat4(&(gait[parent].inverse() * layer[spine])).normalize();
        overlay[spine].translation = base[spine].translation;
    }
    for (index, (local, raised)) in base.iter_mut().zip(overlay).enumerate() {
        let mut bone = index;
        while bone != spine {
            let Ok(parent) = usize::try_from(rig.parent_indices[bone]) else {
                break;
            };
            bone = parent;
        }
        if bone == spine {
            *local = local.blend(raised, weight);
        }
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
