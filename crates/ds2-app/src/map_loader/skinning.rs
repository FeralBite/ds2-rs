use ds2_formats::{Flver2, MorphemeRig};
use glam::{Mat4, Quat, Vec3};

#[derive(Debug, Clone, Default)]
pub(super) struct PartSkin {
    pub slots: Vec<Option<usize>>,
    twists: Vec<Twist>,
}

#[derive(Debug, Clone)]
struct Twist {
    slot: usize,
    driver: usize,
    distal: usize,
    pivot: Vec3,
    axis: Vec3,
}

impl PartSkin {
    pub fn new(part: &Flver2, rig: &MorphemeRig) -> Self {
        let slots = rig.palette_indices(part);
        let rest = part.compute_bind_pose_matrices();
        let twists = part
            .bones
            .iter()
            .enumerate()
            .filter_map(|(slot, b)| {
                let end = match b.name.as_str() {
                    "L_ForeTwist" => "L_Hand",
                    "R_ForeTwist" => "R_Hand",
                    "LUpArmTwist" => "L_Forearm",
                    "RUpArmTwist" => "R_Forearm",
                    _ => return None,
                };
                if rig.bone_names.iter().any(|n| b.matches_name(n)) {
                    return None;
                }
                let child = part.bones.iter().position(|bone| bone.matches_name(end))?;
                let pivot = rest[slot].w_axis.truncate();
                let axis = (rest[child].w_axis.truncate() - pivot).try_normalize()?;
                Some(Twist {
                    slot,
                    driver: slots[slot]?,
                    distal: slots[child]?,
                    pivot,
                    axis,
                })
            })
            .collect();
        Self { slots, twists }
    }

    pub fn palette(&self, delta: &[Mat4]) -> Vec<Mat4> {
        let mut result: Vec<_> = self
            .slots
            .iter()
            .map(|s| s.map_or(Mat4::IDENTITY, |i| delta[i]))
            .collect();
        for t in &self.twists {
            let base = delta[t.driver];
            // Relative rotation in bind space. Project away wrist/elbow flexion
            // before sharing half the axial rotation with the helper.
            let relative = Quat::from_mat4(&base).inverse() * Quat::from_mat4(&delta[t.distal]);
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
            let q = Quat::from_axis_angle(t.axis, angle);
            result[t.slot] = base * Mat4::from_rotation_translation(q, t.pivot - q * t.pivot);
        }
        result
    }
}

#[test]
fn twist_shares_roll_without_bending_the_segment() {
    let pivot = Vec3::Y;
    let skin = PartSkin {
        slots: vec![Some(0)],
        twists: vec![Twist {
            slot: 0,
            driver: 0,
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
