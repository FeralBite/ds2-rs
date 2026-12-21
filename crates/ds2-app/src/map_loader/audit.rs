//! Headless equivalent of shader.wgsl skinning for the rig diagnostic.
use super::skinning::PartBinding;
use anyhow::Context;
use ds2_formats::{Flver2, MorphemeRig, NsaAnimationClip};
use ds2_render::BonePaletteUniform;
use glam::{Mat4, Quat, Vec3, Vec4};

fn skin(palette: &BonePaletteUniform, point: Vec3, ids: [u16; 4], weights: [f32; 4]) -> Vec3 {
    let ids = ids.map(usize::from);
    let strongest = (1..4).fold(0, |a, b| if weights[b] > weights[a] { b } else { a });
    let anchor = Vec4::from_array(palette.rigid[ids[strongest]][0]);
    let mut real = Vec4::ZERO;
    let mut dual = Vec4::ZERO;
    for (id, w) in ids.into_iter().zip(weights) {
        if w == 0. {
            continue;
        }
        let [q, d] = palette.rigid[id].map(Vec4::from_array);
        if q.length_squared() < 0.5 {
            return ids
                .into_iter()
                .zip(weights)
                .map(|(i, w)| {
                    Mat4::from_cols_array_2d(&palette.bones[i]).transform_point3(point) * w
                })
                .sum();
        }
        let signed = if anchor.dot(q) < 0. { -w } else { w };
        real += q * signed;
        dual += d * signed;
    }
    let inv = real.length_recip();
    let q = Quat::from_vec4(real * inv);
    q * point + 2. * (Quat::from_vec4(dual * inv) * q.conjugate()).xyz()
}

pub(super) fn report(
    part: &Flver2,
    binding: &PartBinding,
    rig: &MorphemeRig,
    map: Option<&[u16]>,
    clips: &[(i32, NsaAnimationClip)],
) -> anyhow::Result<()> {
    let mut missing = std::collections::BTreeSet::new();
    let mut vertices = Vec::new();
    for (mi, mesh) in part.meshes.iter().enumerate() {
        for (vi, v) in mesh.vertices.iter().enumerate() {
            let (ids, weights) = mesh.resolve_vertex_skinning(v);
            for (id, w) in ids.into_iter().zip(weights) {
                let i = usize::from(id);
                anyhow::ensure!(
                    i < binding.slots.len() && i < ds2_render::MAX_SKIN_BONES,
                    "invalid palette slot {i}"
                );
                if w > 0. && binding.slots[i].is_none() {
                    missing.insert(&part.bones[i].name);
                }
            }
            vertices.push((mi, vi, v.position, ids, weights));
        }
    }
    println!(
        "{} meshes, weighted inherited=None {missing:?}",
        part.meshes.len()
    );
    let inverse = rig.inverse_bind().context("invalid bind pose")?;
    for (id, clip) in clips {
        let mut worst = (0f32, 0, 0, 0);
        for frame in 0..=(clip.duration * 60.).round() as u32 {
            let pose = rig.sample_pose(map, clip, frame as f32 / 60., false);
            let world = rig.world(&pose).context("invalid pose")?;
            let delta: Vec<_> = world
                .iter()
                .zip(&inverse)
                .map(|(m, inv)| *m * *inv)
                .collect();
            let palette = BonePaletteUniform::from_matrices(&binding.palette(&delta));
            let segments: Vec<_> = world
                .iter()
                .zip(&rig.parent_indices)
                .filter_map(|(m, &parent)| {
                    let start = world.get(parent as usize)?.w_axis.truncate();
                    let axis = m.w_axis.truncate() - start;
                    let len = axis.length_squared();
                    (len > 1e-10).then(|| (start, axis, axis / len))
                })
                .collect();
            anyhow::ensure!(!segments.is_empty(), "rig has no segments");
            for &(mi, vi, p, ids, w) in &vertices {
                let point = skin(&palette, p, ids, w);
                let nearest = segments
                    .iter()
                    .map(|&(start, axis, projection)| {
                        let offset = point - start;
                        (offset - axis * offset.dot(projection).clamp(0., 1.)).length_squared()
                    })
                    .fold(f32::INFINITY, f32::min);
                if nearest > worst.0 {
                    worst = (nearest, frame, mi, vi)
                }
            }
        }
        let (sq, f, m, v) = worst;
        let role = if *id == super::CLIP_ID_JOG {
            "Jog"
        } else {
            "R1_1"
        };
        println!(
            "{role} clip_id={id} max vertex-to-bone-segment={:.6} m frame={f} mesh={m} vertex={v}",
            sq.sqrt()
        );
    }
    Ok(())
}
