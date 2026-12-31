//! VFS map scene loader combining `.msb` placements, `.tpfbhd`/`.tpfbdt` textures, and
//! `.mapbhd`/`.mapbdt` `FLVER2` models.

fn load_regulation_entry(
    vfs: &VirtualFileSystem,
    archive: &Bnd4Archive,
    file_name: &str,
) -> anyhow::Result<Vec<u8>> {
    for dir in ["param", "emevd"] {
        if dir == "emevd" && !file_name.ends_with(".emevd") {
            break;
        }
        let path = format!("{dir}/{file_name}");
        if vfs.resolve_layer(&path).is_ok() {
            return Ok(vfs.read(&path)?);
        }
    }
    Ok(archive.entry_bytes_by_path(file_name)?.to_vec())
}

mod enemy;
mod gear;
pub mod npc;
pub use enemy::EnemyAssets;
use std::sync::Arc;
mod rig_debug;
mod skinning;
use skinning::PartSkin;
use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use ds2_core::{AttackKind, CollisionWorld};
use ds2_formats::{
    Bnd4Archive, Bxf4Archive, DUMMY_RIGHT_HAND_WEAPON, DdsImage, Flver2, HkxCollisionMesh,
    MorphemeBundle, MorphemeRig, MsbFile, NsaAnimationClip, TpfPackage, map_collision_archive_stem,
    morpheme::LocalPose,
};
use ds2_mod::ModEngine;
use ds2_render::SceneModelInput;
use ds2_vfs::{VfsPath, VirtualFileSystem};
use glam::Mat4;
use tracing::{debug, info, warn};

/// Verified `c0001.anibnd.dcx` Morpheme clip entry IDs (male default locomotion & dodge set).
pub const CLIP_ID_IDLE: i32 = 5;
pub const CLIP_ID_WALK: i32 = 47;
pub const CLIP_ID_JOG: i32 = 46;
pub const CLIP_ID_SPRINT: i32 = 43;
pub const CLIP_ID_FAST_ROLL: i32 = ds2_core::RollTier::Fast.clip_id().unwrap();
pub const CLIP_ID_FAT_ROLL: i32 = ds2_core::RollTier::Fat.clip_id().unwrap();
pub const CLIP_ID_BACKSTEP: i32 = 767;

pub use gear::Kit as PlayerKit;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartOwner {
    Rig,
    Base(u32),
    Armor(u32),
}
const BASE_PARTS: [(&str, u32, &str); 6] = [
    ("Face", 1001, "model/parts/face/fg_1001_m.bnd"),
    ("Scalp", 1002, "model/parts/face/fg_2001_m.bnd"),
    ("Hair", 1003, "model/parts/face/fg_7001_m.bnd"),
    ("Torso", 1004, "model/parts/body/bd_1001_m.bnd"),
    ("Arms", 1005, "model/parts/arm/am_1001_m.bnd"),
    ("Legs", 1006, "model/parts/leg/lg_1001_m.bnd"),
];

/// Resolved clip keys for player locomotion and dodge actions.
#[derive(Debug, Clone, Default)]
pub struct ResolvedPlayerClips {
    pub idle: Option<String>,
    pub walk: Option<String>,
    pub jog: Option<String>,
    pub sprint: Option<String>,
    pub fast_roll: Option<String>,
    pub fat_roll: Option<String>,
    pub backstep: Option<String>,
    pub fat_backstep: Option<String>,
    pub failed_roll: Option<String>,
    pub failed_backstep: Option<String>,
    pub attacks: HashMap<AttackKind, String>,
    pub left: HashMap<AttackKind, String>,
    pub dual: HashMap<AttackKind, String>,
    pub jump: Option<String>,
    pub fall: Option<String>,
    pub landing: Option<String>,
    pub walk_turn: Option<String>,
    pub jog_turn: Option<String>,
}

/// Decoded map model ready for GPU upload along with all `.msb` placement transforms.
#[derive(Debug, Clone)]
pub struct LoadedMapModel {
    pub model_name: String,
    pub flver: Flver2,
    pub instances: Vec<Mat4>,
}

/// Complete decoded map scene loaded from `DS2_GAME_DIR` + mods via `ds2-vfs`.
#[derive(Debug, Clone, Default)]
pub struct LoadedMapScene {
    pub map_id: String,
    pub models: Vec<LoadedMapModel>,
    pub textures: HashMap<String, DdsImage>,
    pub placed_instance_count: usize,
    pub collision_meshes: Vec<(HkxCollisionMesh, Mat4)>,
    pub map_collision_parts_loaded: usize,
    pub connect_collision_parts_loaded: usize,
    pub object_collision_parts_loaded: usize,
    pub player_assets: Option<LoadedPlayerAssets>,
    pub navmesh: Option<ds2_core::navmesh::NavMesh>,
    pub friendly_npcs: Vec<npc::LoadedFriendlyNpc>,
    pub enemy_assets: Option<EnemyAssets>,
}

fn ensure_skin_diffuse(textures: &mut HashMap<String, DdsImage>) {
    for stem in ["bd_1001_m_1_d", "bd_1001_f_1_d"] {
        textures.entry(stem.into()).or_insert_with(|| DdsImage {
            width: 1,
            height: 1,
            array_layers: 1,
            format: ds2_formats::DdsPixelFormat::Rgba8Unorm { srgb: true },
            mips: vec![ds2_formats::DdsMipLevel {
                level: 0,
                width: 1,
                height: 1,
                data: vec![195, 146, 117, 255],
            }],
        });
    }
}

impl LoadedMapScene {
    /// Borrows model inputs for [`ds2_render::GpuScene::upload`].
    pub fn as_scene_inputs(&self) -> Vec<SceneModelInput<'_>> {
        self.models
            .iter()
            .map(|m| SceneModelInput {
                name: &m.model_name,
                flver: &m.flver,
                instances: &m.instances,
            })
            .collect()
    }

    /// Builds a deterministic `rapier3d` [`CollisionWorld`] from all loaded non-killplane `.hkx`
    /// map, connect, and object collision meshes.
    /// Majula’s m0100 rocks are baked into area HKX. Overlaying the visual
    /// faces adds overlapping, oppositely wound contacts on their skirts.
    pub fn build_collision_world(&self) -> CollisionWorld {
        let mut world = CollisionWorld::new();
        for (mesh, xform) in &self.collision_meshes {
            world.add_hkx_collision(mesh, *xform);
        }
        world.step();
        let stats = world.stats();
        info!(
            map_id = %self.map_id,
            map_collision_parts = self.map_collision_parts_loaded,
            connect_collision_parts = self.connect_collision_parts_loaded,
            object_collision_parts = self.object_collision_parts_loaded,
            trimesh_count = stats.trimesh_count,
            triangle_count = stats.triangle_count,
            convex_hull_count = stats.convex_hull_count,
            convex_vertex_count = stats.convex_vertex_count,
            world_min = ?stats.world_min,
            world_max = ?stats.world_max,
            "built collision world"
        );
        world
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GraphPose {
    pub filter: Option<u16>,
    pub clip: i32,
    pub switch: u16,
    pub node: u16,

    pub mirror: bool,
}

/// Loaded player master skeleton, armor parts, right-hand weapon, Morpheme rig, and `.nsa` clips.
#[derive(Debug, Clone)]
pub struct LoadedPlayerAssets {
    common_textures: Arc<HashMap<String, DdsImage>>,
    pub(crate) graph: ds2_core::morpheme_runtime::MorphemeRuntime,
    pub(crate) scripted: HashMap<u32, i32>,
    pub(crate) motions: HashMap<i32, ds2_core::morpheme_runtime::MotionRoute>,
    pub(crate) swap: Option<ds2_core::morpheme_runtime::SwapRoute>,
    pub(crate) previous_stance: [Option<GraphPose>; 3],
    pub(crate) guard_route: Option<ds2_core::morpheme_runtime::GuardRoute>,
    pub(crate) graph_routes: HashMap<i32, ds2_core::morpheme_runtime::AttackRoute>,
    pub(crate) dispatch: [Option<ds2_core::morpheme_runtime::Dispatch>; 4],
    pub(crate) guard_left: bool,
    pub(crate) parry_left: bool,
    pub(crate) graph_parry: Option<i32>,
    pub(crate) graph_pose: Option<GraphPose>,
    pub(crate) gait_trees: [Option<u16>; 2],
    pub(crate) pose_summary: Option<(u16, usize, i32)>,
    pub(crate) graph_arms: [Option<GraphPose>; 2],
    pub timelines: ds2_core::timeact::Timelines,
    pub(crate) kit: gear::Kit,
    pub skeleton: Arc<Flver2>,
    pub rig: Option<Arc<MorphemeRig>>,
    pub anim_to_rig: Option<Vec<u16>>,
    pub parts: Vec<(String, Flver2)>,
    pub loaded_part_ids: Vec<(String, PartOwner)>,
    pub shield: Option<(String, Flver2)>,
    pub weapon_grip: Mat4,
    pub shield_grip: Mat4,
    pub right_weapon: Option<(String, Flver2)>,
    pub textures: HashMap<String, DdsImage>,
    pub clips: Arc<HashMap<String, NsaAnimationClip>>,
    pub clips_by_id: Arc<HashMap<i32, String>>,
    pub resolved_clips: ResolvedPlayerClips,
    pub bind_pose: Vec<Mat4>,
    pub inverse_bind: Vec<Mat4>,
    rig_inverse_bind: Vec<Mat4>,
    skeleton_slots: Vec<Option<usize>>,
    part_skins: Vec<PartSkin>,
}

const PLAYER_ANIBND: &str = "morpheme4/chr/c0001.anibnd.dcx";

/// Read only the animation bundle and matching NSA headers. Clip IDs belong to
/// the binder entries, while c0001.nmb supplies the rig and channel maps.
pub fn list_player_clips(vfs: &VirtualFileSystem, filter: &str) -> anyhow::Result<()> {
    write_player_clips(vfs, filter, std::io::stdout().lock())
}

fn write_player_clips(
    vfs: &VirtualFileSystem,
    filter: &str,
    mut out: impl std::io::Write,
) -> anyhow::Result<()> {
    let bytes = vfs.read_decompressed(&VfsPath::parse(PLAYER_ANIBND)?)?;
    let bnd = Bnd4Archive::parse(&bytes)?;
    let filter = filter.to_ascii_lowercase();
    let mut found_rig = false;
    let mut rows = Vec::new();
    for entry in bnd.entries() {
        let path = entry
            .name
            .as_deref()
            .or(entry.virtual_path.as_deref())
            .unwrap_or_default();
        let file = path.rsplit(['\\', '/']).next().unwrap_or_default();
        if file.eq_ignore_ascii_case("c0001.nmb") {
            let bundle = MorphemeBundle::parse_simple_bundle(&bnd.entry_bytes(entry.index)?)?;
            found_rig = !bundle.rigs.is_empty();
        } else if let Some((name, ext)) = file.rsplit_once('.')
            && ext.eq_ignore_ascii_case("nsa")
            && name.to_ascii_lowercase().contains(&filter)
        {
            let raw = bnd.entry_bytes(entry.index)?;
            let duration = raw
                .get(0x28..0x2c)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .filter(|d| d.is_finite() && *d >= 0.)
                .with_context(|| format!("invalid NSA duration in {file}"))?;
            rows.push((entry.id.unwrap_or(-1), name, duration));
        }
    }
    anyhow::ensure!(found_rig, "missing c0001.nmb rig in {PLAYER_ANIBND}");
    rows.sort_unstable_by_key(|&(id, name, _)| (id, name));
    for (id, name, duration) in rows {
        writeln!(
            out,
            "clip_id={id} clip_name={name} duration_sec={duration:.6}"
        )?;
    }
    Ok(())
}

// The c0001 and c1000 clips cover every channel except CharacterWorldSpaceTM. Ignore
// unrelated or partial maps rather than silently assigning a limb twice.
fn full_channel_map(bundle: &MorphemeBundle) -> Option<&[u16]> {
    let rig = bundle.rigs.first()?;
    let n = rig.bone_names.len();
    let first = usize::from(rig.bone_names.first()? == "CharacterWorldSpaceTM");
    bundle
        .anim_to_rig_maps
        .iter()
        .find(|map| {
            if map.len() != n - first {
                return false;
            }
            let mut used = vec![false; n];
            map.iter().all(|&r| {
                let r = usize::from(r);
                r >= first && r < n && !std::mem::replace(&mut used[r], true)
            })
        })
        .map(Vec::as_slice)
}

/// Headless bind-space and animated-world comparison, without loading Majula or textures.
pub fn dump_rig_debug(vfs: &VirtualFileSystem) -> anyhow::Result<()> {
    let bytes = vfs.read_decompressed(&VfsPath::parse(PLAYER_ANIBND)?)?;
    let animations = Bnd4Archive::parse(&bytes)?;
    let mut bundle = None;
    let mut roll = None;
    for entry in animations.entries() {
        let file = entry
            .name
            .as_deref()
            .or(entry.virtual_path.as_deref())
            .unwrap_or_default()
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if file == "c0001.nmb" {
            bundle = Some(MorphemeBundle::parse_simple_bundle(
                &animations.entry_bytes(entry.index)?,
            )?);
        } else if file.ends_with(".nsa")
            && (entry.id == Some(CLIP_ID_FAST_ROLL)
                || (roll.is_none() && file.starts_with("a00_12_0021")))
        {
            roll = Some(NsaAnimationClip::parse(
                file,
                &animations.entry_bytes(entry.index)?,
            )?);
        }
    }
    let bundle = bundle.context("missing c0001.nmb")?;
    let rig = bundle.rigs.first().context("missing AnimRigDef")?;
    let clip = roll.context("missing FastRoll")?;
    let time = clip.duration * 0.5;
    let pose = rig.sample_pose(full_channel_map(&bundle), &clip, time, false);
    let bind = rig
        .world(&rig.bind_locals)
        .context("invalid AnimRigDef bind pose")?;
    let animated = rig.world(&pose).context("invalid FastRoll pose")?;
    println!(
        "c0001 ({} bones) FastRoll {time:.3}s, FLVER Y-up metres, world quaternion xyzw",
        bind.len()
    );
    let kit = gear::Kit::load(vfs)?;
    for (index, names) in [
        (1, &[][..]),
        (
            3,
            &["L_Thigh", "L_Calf", "L_Foot", "LCalfTwist", "RCalfTwist"][..],
        ),
        (
            2,
            &[
                "L_UpperArm",
                "L_Forearm",
                "R_UpperArm",
                "R_Forearm",
                "R_Hand",
            ][..],
        ),
    ] {
        let Some(path) = kit.armor_path(vfs, index) else {
            continue;
        };
        let path = path.as_str();
        let bytes = vfs.read_decompressed(&VfsPath::parse(path)?)?;
        let bnd = Bnd4Archive::parse(&bytes)?;
        let entry = bnd
            .entries()
            .iter()
            .find(|e| {
                e.name
                    .as_deref()
                    .or(e.virtual_path.as_deref())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(".flv"))
            })
            .with_context(|| format!("missing FLVER in {path}"))?;
        use ds2_formats::FlverLayoutSemantic::{BoneIndices, BoneWeights};
        let mut layouts = Vec::new();
        let part = Flver2::parse_with_layouts(&bnd.entry_bytes(entry.index)?, |layout| {
            for member in layout {
                if matches!(member.semantic, BoneIndices | BoneWeights) {
                    let desc = format!("{:?}={:?}", member.semantic, member.data_type);
                    if !layouts.contains(&desc) {
                        layouts.push(desc);
                    }
                }
            }
        })?;
        println!("{path} ({} bones) {}", part.bones.len(), layouts.join(" "));
        if index == 1 {
            continue;
        }
        let rest = part.compute_bind_pose_matrices();
        let skinning = PartSkin::new(&part, rig);
        let slots = &skinning.slots;
        let delta: Vec<_> = animated
            .iter()
            .zip(&bind)
            .map(|(a, b)| *a * b.inverse())
            .collect();
        let palette = skinning.palette(&delta);
        rig_debug::report(&part, &rest, &palette, index == 3);
        let mut remaining = if index == 2 { 28 } else { 5 };
        for (f, bone) in part.bones.iter().enumerate() {
            let direct = rig.bone_names.iter().position(|n| bone.matches_name(n));
            if !names.iter().any(|n| bone.matches_name(n))
                && !(index == 2 && (direct.is_none() || bone.name.to_lowercase().contains("twist")))
            {
                continue;
            }
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            let skin = palette[f];
            let bind_skin = slots[f].map_or(Mat4::IDENTITY, |r| bind[r] * bind[r].inverse());
            let err = (bind_skin * rest[f] * rest[f].inverse() - Mat4::IDENTITY)
                .to_cols_array()
                .into_iter()
                .map(f32::abs)
                .fold(0., f32::max);
            let detail = direct.map_or_else(
                || format!("inherited={:?} bind_q_dot=n/a", slots[f]),
                |r| {
                    let (_, q, p) = bind[r].to_scale_rotation_translation();
                    let (_, qf, pf) = rest[f].to_scale_rotation_translation();
                    format!(
                        "pos_err={:.5} bind_q_dot={:.5} roll={:.4}",
                        p.distance(pf),
                        q.dot(qf).abs(),
                        skin.transform_point3(pf)
                    )
                },
            );
            println!(
                "{} {detail} skin_det={:.5} max_bind_err={err:.2e}",
                bone.name,
                skin.determinant()
            );
        }
    }
    Ok(())
}

fn resolve_role<'a>(
    clips: &'a HashMap<String, NsaAnimationClip>,
    prefix: &str,
    id: i32,
    attack: bool,
) -> Option<&'a str> {
    clips
        .iter()
        .filter(|(name, c)| {
            !attack || (c.duration >= 0.1 && !name.contains("_41_") && !name.contains("_43_"))
        })
        .filter_map(|(name, c)| {
            let exact = name.starts_with(prefix);
            (exact || c.clip_id == Some(id)).then_some((!exact, name.as_str()))
        })
        .min()
        .map(|(_, name)| name)
}

impl LoadedPlayerAssets {
    pub(crate) fn action_clip_frames(&self) -> ds2_core::physics::ActionClipFrames {
        let frames = |key: &Option<String>| {
            self.clips
                .get(key.as_ref()?)
                .filter(|clip| clip.duration.is_finite())
                .map(NsaAnimationClip::duration_frames_60hz)
                .filter(|&n| n > 0)
        };
        let clips = &self.resolved_clips;
        ds2_core::physics::ActionClipFrames {
            fast_roll: frames(&clips.fast_roll),
            fat_roll: frames(&clips.fat_roll),
            backstep: frames(&clips.backstep),
            fat_backstep: frames(&clips.fat_backstep),
            landing: frames(&clips.landing),
            ..Default::default()
        }
    }

    /// Finds the first clip key matching any of `prefixes` (sorted deterministically).
    pub fn find_clip_by_prefixes(&self, prefixes: &[&str]) -> Option<&str> {
        let mut keys: Vec<&str> = self.clips.keys().map(String::as_str).collect();
        keys.sort_unstable();
        for prefix in prefixes {
            if let Some(k) = keys.iter().copied().find(|k| k.starts_with(prefix)) {
                return Some(k);
            }
        }
        None
    }

    /// Resolves a clip by verified archive/Morpheme ID first, falling back to `prefixes`.
    pub fn find_clip_by_id_or_prefixes(&self, clip_id: i32, prefixes: &[&str]) -> Option<&str> {
        self.clips_by_id
            .get(&clip_id)
            .map(String::as_str)
            .or_else(|| self.find_clip_by_prefixes(prefixes))
    }

    /// Evaluates bone transforms for `clip_name` at `time_sec` (looping), returning
    /// `(master_animated_world, per_part_skin_palettes, right_hand_socket_local)`.
    pub fn evaluate_pose(
        &self,
        clip_name: Option<&str>,
        time_sec: f32,
    ) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        self.evaluate_pose_mode(clip_name, time_sec, true)
    }

    /// Evaluates bone transforms for `clip_name` at `time_sec` with explicit looping mode,
    /// remapping Morpheme `.nsa` channels by bone name through [`Self::rig`].
    pub fn evaluate_pose_mode(
        &self,
        clip_name: Option<&str>,
        time_sec: f32,
        looping: bool,
    ) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        self.skin_pose(&self.sample_pose(clip_name, time_sec, looping))
    }

    pub fn sample_pose(&self, name: Option<&str>, seconds: f32, looping: bool) -> Vec<LocalPose> {
        let Some(rig) = &self.rig else { return vec![] };
        let Some(clip) = name.and_then(|n| self.clips.get(n)) else {
            return rig.bind_locals.clone();
        };
        rig.sample_pose(self.anim_to_rig.as_deref(), clip, seconds, looping)
    }

    // The retail medium-shield parry is authored for the right hand. Reflect
    // model-space motion relative to bind so the rig keeps its local bone axes.
    pub fn mirror_parry(&self, pose: &mut [LocalPose]) {
        let Some(rig) = &self.rig else { return };
        let Some(delta) = rig.deltas(pose, &self.rig_inverse_bind) else {
            return;
        };
        let mirror = Mat4::from_scale(glam::Vec3::new(-1., 1., 1.));
        let world: Vec<_> = rig
            .bone_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let other = name
                    .strip_prefix("L_")
                    .map(|n| format!("R_{n}"))
                    .or_else(|| name.strip_prefix("R_").map(|n| format!("L_{n}")));
                let j = other
                    .and_then(|n| rig.bone_names.iter().position(|b| b == &n))
                    .unwrap_or(i);
                mirror * delta[j] * mirror * self.rig_inverse_bind[i].inverse()
            })
            .collect();
        for (i, local) in pose.iter_mut().enumerate() {
            let parent = rig.parent_indices[i];
            let m = if parent < 0 {
                world[i]
            } else {
                world[parent as usize].inverse() * world[i]
            };
            local.translation = m.w_axis.truncate();
            local.rotation = glam::Quat::from_mat4(&m).normalize();
        }
    }

    pub fn skin_pose(&self, pose: &[LocalPose]) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        let Some(world) = self.rig.as_ref().and_then(|rig| rig.world(pose)) else {
            return self.evaluate_t_pose();
        };
        // Morpheme rotations and translations were converted to FLVER
        // coordinates on decode. Keep raw weapon frames out of the skin palette.
        let delta: Vec<_> = world
            .iter()
            .zip(&self.rig_inverse_bind)
            .map(|(m, inv)| *m * *inv)
            .collect();
        let world_bones: Vec<_> = self
            .skeleton_slots
            .iter()
            .zip(&self.bind_pose)
            .zip(&self.skeleton.bones)
            .map(|((slot, &bind), bone)| {
                slot.map_or(bind, |i| match bone.name.as_str() {
                    "R_Weapon" | "L_Weapon" => world[i],
                    _ => delta[i] * bind,
                })
            })
            .collect();
        let palettes = self
            .part_skins
            .iter()
            .map(|skin| skin.palette(&delta))
            .collect();
        let primary_socket = self
            .skeleton
            .socket_world_matrix(self.primary_socket(), &world_bones);
        (world_bones, palettes, primary_socket)
    }

    /// Returns identity skin matrices for every part so bind-pose alignment can be inspected
    /// independently of animation tracks (`T` key / `--t-pose`).
    pub fn evaluate_t_pose(&self) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        let palettes = self
            .parts
            .iter()
            .map(|(_name, part)| vec![Mat4::IDENTITY; part.bones.len()])
            .collect();
        let primary_socket = self
            .skeleton
            .socket_world_matrix(self.primary_socket(), &self.bind_pose);
        (self.bind_pose.clone(), palettes, primary_socket)
    }
}

fn load_timelines(
    vfs: &VirtualFileSystem,
    path: &str,
    bundle: &MorphemeBundle,
    raw: &[u8],
    binder: &Bnd4Archive,
) -> ds2_core::timeact::Timelines {
    let load = || -> anyhow::Result<_> {
        let bytes = vfs.read_decompressed(&VfsPath::parse(path)?)?;
        let bank = ds2_formats::timeact::TimeActBank::parse(&bytes)?;
        let tracks = ds2_formats::timeact::clip_tracks(bundle, raw);
        let tracks = ds2_formats::timeact::resolve_tracks(&bank, tracks, binder);
        let actions = ds2_core::timeact::compile_bank(&bank, &tracks);
        info!(
            path,
            timelines = bank.timelines.len(),
            resolved_clips = actions.len(),
            total_mapped_clips = tracks.len(),
            events = actions.values().map(|a| a.mapped()).sum::<usize>(),
            "loaded TimeAct"
        );
        Ok(actions)
    };
    load().unwrap_or_else(|error| {
        warn!(path,%error,"missing TimeAct bank");
        Default::default()
    })
}

/// Loads the player character skeleton (`c0001.bnd`), optional armor/weapon parts, and Morpheme
/// animation clips (`morpheme4/chr/c0001.anibnd.dcx`) from `vfs`.
pub fn load_player_assets(vfs: &VirtualFileSystem) -> anyhow::Result<LoadedPlayerAssets> {
    let chr_path = VfsPath::parse("model/chr/c0001.bnd")?;
    let chr_bytes = vfs
        .read_decompressed(&chr_path)
        .with_context(|| format!("failed to read '{chr_path}'"))?;
    let chr_bnd = Bnd4Archive::parse(&chr_bytes).context("failed to parse c0001.bnd")?;
    let flv_entry = chr_bnd
        .entries()
        .iter()
        .find(|e| {
            e.virtual_path
                .as_deref()
                .or(e.name.as_deref())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .ends_with(".flv")
        })
        .ok_or_else(|| anyhow::anyhow!("c0001.bnd contains no .flv skeleton"))?;
    let skeleton = Flver2::parse(&chr_bnd.entry_bytes(flv_entry.index)?)
        .context("failed to parse c0001.flv")?;
    let bind_pose = skeleton.compute_bind_pose_matrices();

    let mut textures = HashMap::new();
    let mut parts = Vec::new();
    let mut loaded_part_ids = Vec::new();

    if !skeleton.meshes.is_empty() {
        parts.push(("c0001.flv".to_owned(), skeleton.clone()));
        loaded_part_ids.push(("Base Rig Mesh".to_owned(), PartOwner::Rig));
    }

    let mut kit = gear::Kit::load(vfs)?;
    // The palm dummy sits closest to the hand joint. Other dummies on the
    // same bone can be offset along a weapon or an effect attachment.
    kit.loadout.palm_sockets = ["R_Hand", "L_Hand"].map(|name| {
        skeleton
            .dummies
            .iter()
            .filter(|d| {
                d.reference_id >= 0
                    && d.position.is_finite()
                    && skeleton
                        .bones
                        .get(d.parent_bone_index as usize)
                        .is_some_and(|bone| bone.name == name)
            })
            .min_by(|a, b| {
                a.position
                    .length_squared()
                    .total_cmp(&b.position.length_squared())
            })
            .map(|d| d.reference_id)
    });
    let mut paths = Vec::new();
    for i in 0..4 {
        if let Some(g) = kit.loadout.equipped(i + 6) {
            let path = kit
                .armor_path(vfs, i)
                .context("missing starting armor model")?;
            paths.push((
                kit.catalog.get(g).unwrap().name.clone(),
                PartOwner::Armor(g.id()),
                path,
            ));
        }
    }
    paths.extend(
        BASE_PARTS.map(|(name, id, path)| (name.to_owned(), PartOwner::Base(id), path.to_owned())),
    );
    for (label, part_id, path) in paths {
        let part_path = path.as_str();
        let before = parts.len();
        if let Ok(vp) = VfsPath::parse(part_path)
            && let Ok(bytes) = vfs.read_decompressed(&vp)
            && let Ok(bnd) = Bnd4Archive::parse(&bytes)
        {
            for entry in bnd.entries() {
                let entry_name = entry
                    .virtual_path
                    .as_deref()
                    .or(entry.name.as_deref())
                    .unwrap_or_default();
                let lower = entry_name.to_ascii_lowercase();
                if lower.ends_with(".flv") || lower.ends_with(".flver") {
                    if let Ok(raw) = bnd.entry_bytes(entry.index)
                        && let Ok(mut flver) = Flver2::parse(&raw)
                    {
                        if matches!(part_id, PartOwner::Armor(_)) {
                            skinning::bind_cape(&mut flver);
                            skinning::weld_manchette_weights(&mut flver);
                        }
                        info!(
                            ?part_id,
                            label,
                            bnd_path = part_path,
                            flver_name = entry_name,
                            bones = flver.bones.len(),
                            meshes = flver.meshes.len(),
                            "loaded player part"
                        );
                        parts.push((entry_name.to_owned(), flver));
                        loaded_part_ids.push((label.to_owned(), part_id));
                    }
                } else if lower.ends_with(".tpf")
                    && let Ok(raw) = bnd.entry_bytes(entry.index)
                    && let Ok(tpf) = TpfPackage::parse(&raw)
                {
                    for te in tpf.entries {
                        if let Ok(dds) = te.parse_dds() {
                            textures.insert(te.name.to_ascii_lowercase(), dds);
                        }
                    }
                }
            }
        } else {
            warn!(
                ?part_id,
                label,
                bnd_path = part_path,
                "player part missing from VFS"
            );
        }
        anyhow::ensure!(
            !matches!(part_id, PartOwner::Armor(_)) || parts.len() > before,
            "missing starting armor {part_id:?} at {path}"
        );
    }

    info!(
        loaded_parts = ?loaded_part_ids,
        "player starter equipment summary"
    );

    let mut load_item = |paths: &[&str]| {
        let mut item = None;
        for &wp_path in paths {
            if let Ok(vp) = VfsPath::parse(wp_path)
                && let Ok(bytes) = vfs.read_decompressed(&vp)
                && let Ok(bnd) = Bnd4Archive::parse(&bytes)
            {
                for entry in bnd.entries() {
                    let entry_name = entry
                        .virtual_path
                        .as_deref()
                        .or(entry.name.as_deref())
                        .unwrap_or_default();
                    let lower = entry_name.to_ascii_lowercase();
                    if (lower.ends_with(".flv") || lower.ends_with(".flver")) && item.is_none() {
                        if let Ok(raw) = bnd.entry_bytes(entry.index)
                            && let Ok(flver) = Flver2::parse(&raw)
                        {
                            item = Some((entry_name.to_owned(), flver));
                        }
                    } else if lower.ends_with(".tpf")
                        && let Ok(raw) = bnd.entry_bytes(entry.index)
                        && let Ok(tpf) = TpfPackage::parse(&raw)
                    {
                        for te in tpf.entries {
                            if let Ok(dds) = te.parse_dds() {
                                textures.insert(te.name.to_ascii_lowercase(), dds);
                            }
                        }
                    }
                }
                if item.is_some() {
                    break;
                }
            }
        }

        item
    };
    kit.meshes(vfs, &mut load_item)?;
    let common_textures = Arc::new(npc::common_textures(vfs));
    for (stem, image) in common_textures.iter() {
        textures
            .entry(stem.clone())
            .or_insert_with(|| image.clone());
    }
    ensure_skin_diffuse(&mut textures);

    let mut rig = None;
    let mut anim_to_rig = None;
    let mut clips = HashMap::new();
    let mut timelines = Default::default();
    let mut graph = None;
    let mut clips_by_id = HashMap::new();
    if let Ok(vp) = VfsPath::parse(PLAYER_ANIBND)
        && let Ok(bytes) = vfs.read_decompressed(&vp)
        && let Ok(bnd) = Bnd4Archive::parse(&bytes)
    {
        for entry in bnd.entries() {
            let entry_name = entry
                .virtual_path
                .as_deref()
                .or(entry.name.as_deref())
                .unwrap_or_default();
            let lower = entry_name.to_ascii_lowercase();
            if lower.ends_with(".nmb")
                && rig.is_none()
                && let Ok(raw) = bnd.entry_bytes(entry.index)
                && let Ok(bundle) = MorphemeBundle::parse_simple_bundle(&raw)
            {
                let net = ds2_formats::morpheme_network::MorphemeNetwork::parse(&bundle, &raw)?;
                use ds2_formats::morpheme_network::Kind;
                info!(
                    nodes = net.nodes.len(),
                    machines = net
                        .nodes
                        .iter()
                        .filter(|n| matches!(n.kind, Kind::Machine(_)))
                        .count(),
                    controls = net
                        .nodes
                        .iter()
                        .filter(|n| matches!(n.kind, Kind::Control(_)))
                        .count(),
                    messages = net.messages.len(),
                    "loaded player NetworkDef"
                );
                graph = Some(ds2_core::morpheme_runtime::MorphemeRuntime::new(net));

                timelines = load_timelines(vfs, "timeact/chr/c000100_pl.tae", &bundle, &raw, &bnd);
                if let Some(first_rig) = bundle.rigs.first() {
                    info!(
                        nmb = entry_name,
                        rig_bones = first_rig.bone_names.len(),
                        anim_to_rig_maps = bundle.anim_to_rig_maps.len(),
                        "parsed Morpheme AnimRigDef"
                    );
                    rig = Some(first_rig.clone());
                }
                anim_to_rig = full_channel_map(&bundle).map(<[u16]>::to_vec);
            } else if lower.ends_with(".nsa")
                && let Ok(raw) = bnd.entry_bytes(entry.index)
            {
                let stem = entry_name
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(entry_name)
                    .trim_end_matches(".nsa");
                if let Ok(clip) = NsaAnimationClip::parse(stem, &raw) {
                    let clip = if let Some(id) = entry.id {
                        clips_by_id.insert(id, stem.to_owned());
                        clip.with_clip_id(id)
                    } else {
                        clip
                    };
                    clips.insert(stem.to_owned(), clip);
                }
            }
        }
    }

    let rig_inverse_bind = rig
        .as_ref()
        .and_then(MorphemeRig::inverse_bind)
        .unwrap_or_default();
    if rig_inverse_bind.is_empty() {
        warn!("missing or invalid c0001 rig bind pose, retaining FLVER bind pose");
    }
    let slots = |part: &Flver2| {
        rig.as_ref()
            .map(|r| r.palette_indices(part))
            .unwrap_or_default()
    };
    let skeleton_slots = slots(&skeleton);
    let part_skins = parts
        .iter()
        .map(|(_, part)| {
            rig.as_ref()
                .map(|r| PartSkin::new(part, r))
                .unwrap_or_default()
        })
        .collect();
    anyhow::ensure!(!timelines.is_empty(), "missing c0001 graph or TimeAct bank");
    kit.loadout.bind_strike_motions(&timelines);
    let mut assets = LoadedPlayerAssets {
        common_textures,
        graph: graph.context("missing c0001 NetworkDef")?,
        scripted: HashMap::new(),
        motions: HashMap::new(),
        swap: None,
        previous_stance: [None; 3],
        guard_route: None,
        graph_routes: HashMap::new(),
        graph_parry: None,
        dispatch: Default::default(),
        guard_left: true,
        parry_left: true,
        graph_pose: None,
        gait_trees: [None; 2],
        pose_summary: None,
        graph_arms: [None; 2],
        timelines,
        skeleton_slots,
        part_skins,
        skeleton: Arc::new(skeleton),
        rig: rig.map(Arc::new),
        anim_to_rig,
        parts,
        loaded_part_ids,
        kit,
        weapon_grip: Mat4::IDENTITY,
        shield_grip: Mat4::IDENTITY,
        shield: None,
        right_weapon: None,
        textures,
        clips: Arc::new(clips),
        clips_by_id: Arc::new(clips_by_id),
        resolved_clips: ResolvedPlayerClips::default(),
        inverse_bind: bind_pose.iter().map(Mat4::inverse).collect(),
        bind_pose,
        rig_inverse_bind,
    };

    assets.sync_body();
    let log_clip = |role: &str, found: Option<&str>| {
        if let Some(name) = found
            && let Some(clip) = assets.clips.get(name)
        {
            info!(
                role,
                clip_id = ?clip.clip_id,
                clip_name = %name,
                duration_sec = clip.duration,
                frames_60hz = clip.duration_frames_60hz(),
                rig_bones = clip.rig_bone_count,
                "resolved c0001 Morpheme animation clip"
            );
        } else {
            warn!(role, "[warn] no matching c0001 clip");
        }
        found.map(str::to_owned)
    };
    let resolve_and_log = |role: &str, id: i32, prefixes: &[&str]| {
        log_clip(role, assets.find_clip_by_id_or_prefixes(id, prefixes))
    };
    let named = |role, prefix, id| log_clip(role, resolve_role(&assets.clips, prefix, id, false));
    assets.resolved_clips = ResolvedPlayerClips {
        idle: resolve_and_log("Idle", CLIP_ID_IDLE, &["a00_00_0000"]),
        walk: resolve_and_log("Walk", CLIP_ID_WALK, &["a00_03_0010", "a00_03_5010"]),
        jog: resolve_and_log("Jog", CLIP_ID_JOG, &["a00_04_0010", "a00_04_5010"]),
        sprint: resolve_and_log("Sprint", CLIP_ID_SPRINT, &["a00_05_0010", "a00_05_5010"]),
        fast_roll: resolve_and_log("FastRoll", CLIP_ID_FAST_ROLL, &["a00_12_0021"]),
        fat_roll: resolve_and_log("FatRoll", CLIP_ID_FAT_ROLL, &["a00_12_0030"]),
        backstep: resolve_and_log("Backstep", CLIP_ID_BACKSTEP, &["a00_11_0031"]),
        fat_backstep: resolve_and_log("FatBackstep", 766, &["a00_11_0051"]),
        failed_roll: resolve_and_log("FailedRoll", 590, &["a00_12_0040"]),
        failed_backstep: resolve_and_log("FailedBackstep", 764, &["a00_11_0081"]),
        attacks: Default::default(),
        left: Default::default(),
        dual: Default::default(),
        jump: named("JumpTakeoff", "a00_13_0020_", 947),
        fall: named("FallLoop", "a00_14_0010_", 637),
        landing: named("RollLanding", "a00_14_0020_", 620),
        walk_turn: named("WalkTurn180", "a00_03_0071_", 40),
        jog_turn: named("JogTurn180", "a00_04_0071_", 39),
    };

    // Scripted combat requests identify TimeAct motions. Bind their graph
    // states once so archive ordering cannot change the selected animation.
    for (&id, track) in assets.timelines.iter() {
        if matches!(
            track.id,
            161_010 | 161_210 | 170_010 | 20_010_280 | 21_010_300 | 21_010_310 | 21_010_320
        ) && let Some(key) = assets.clips_by_id.get(&id)
            && assets
                .graph
                .network
                .clips
                .get(&(id as u32))
                .and_then(|s| s.strip_suffix(".nsa"))
                .is_some_and(|s| s.eq_ignore_ascii_case(key))
            && let Some(route) = assets.graph.motion_route(id as u32)
        {
            assets.motions.insert(id, route);
            assets
                .scripted
                .entry(track.id)
                .and_modify(|current| *current = (*current).min(id))
                .or_insert(id);
        }
    }
    assets.bind_gear();
    Ok(assets)
}

/// Mounts `DS2_GAME_DIR` and `mods/` (`load_order.toml` + `mod.toml`) into a [`VirtualFileSystem`].
pub fn mount_vfs_with_mods(game_root: &Path) -> anyhow::Result<(VirtualFileSystem, ModEngine)> {
    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(game_root)
        .with_context(|| format!("failed to mount DS2_GAME_DIR at '{}'", game_root.display()))?;

    let mods_dir = game_root.join("mods");
    let loaded_mods = vfs
        .mount_mods_dir(&mods_dir)
        .with_context(|| format!("failed to mount mods directory '{}'", mods_dir.display()))?;
    if !loaded_mods.is_empty() {
        vfs.validate_mod_dependencies()
            .context("invalid mod dependency load order")?;
    }

    let mods = ModEngine::new().context("failed to initialize Lua/WASM mod engine")?;
    for loaded in &loaded_mods {
        if let Some(manifest) = &loaded.manifest {
            mods.run_manifest_entry_point(&vfs, manifest)
                .with_context(|| {
                    format!("failed to run entry point for mod '{}'", manifest.name)
                })?;
        }
    }

    Ok((vfs, mods))
}

/// Derives the texture binder stem for `map_id` (e.g., `"m10_04_00_00"` -> `"t10_04_00_00"`).
pub fn map_texture_archive_stem(map_id: &str) -> String {
    if let Some(rest) = map_id
        .strip_prefix('m')
        .or_else(|| map_id.strip_prefix('M'))
    {
        format!("t{rest}")
    } else {
        map_id.to_owned()
    }
}

/// Loads a map's `.msb` placements, `.tpfbhd`/`.tpfbdt` textures, and `.mapbhd`/`.mapbdt`
/// `FLVER2` models from `vfs`.
pub fn load_map_scene(vfs: &VirtualFileSystem, map_id: &str) -> anyhow::Result<LoadedMapScene> {
    let msb_vpath = VfsPath::parse(&format!("map/{map_id}/{map_id}.msb"))?;
    let msb_bytes = vfs
        .read_decompressed(&msb_vpath)
        .with_context(|| format!("failed to read map MSB '{msb_vpath}'"))?;
    let msb = MsbFile::parse(&msb_bytes)
        .with_context(|| format!("failed to parse map MSB '{msb_vpath}'"))?;

    let mut instances_by_model: HashMap<String, Vec<Mat4>> = HashMap::new();
    for part in &msb.map_pieces {
        let key = part.model_name.to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        instances_by_model
            .entry(key)
            .or_default()
            .push(part.world_matrix());
    }
    let placed_instance_count: usize = instances_by_model.values().map(Vec::len).sum();

    // Load map textures from model/map/t<id>.tpfbhd + .tpfbdt
    let tex_stem = map_texture_archive_stem(map_id);
    let tpfbhd_path = VfsPath::parse(&format!("model/map/{tex_stem}.tpfbhd"))?;
    let tpfbdt_path = VfsPath::parse(&format!("model/map/{tex_stem}.tpfbdt"))?;
    let mut textures = HashMap::new();
    if let (Ok(tpfbhd), Ok(tpfbdt)) = (
        vfs.read_decompressed(&tpfbhd_path),
        vfs.read_path(&tpfbdt_path),
    ) {
        let tpf_bxf = Bxf4Archive::parse(&tpfbhd, &tpfbdt)
            .with_context(|| format!("failed to parse '{tpfbhd_path}'"))?;
        for entry in tpf_bxf.entries() {
            let Ok(raw_tpf) = tpf_bxf.extract_entry(entry.index) else {
                continue;
            };
            let Ok(pkg) = TpfPackage::parse(&raw_tpf) else {
                continue;
            };
            for tex_entry in pkg.entries {
                match tex_entry.parse_dds() {
                    Ok(dds) => {
                        textures.insert(tex_entry.name.to_ascii_lowercase(), dds);
                    }
                    Err(err) => {
                        debug!(texture = %tex_entry.name, %err, "skipping unsupported DDS texture");
                    }
                }
            }
        }
    } else {
        warn!(%tpfbhd_path, "map texture binder not found; using fallback textures");
    }

    // Load map piece FLVER2 models from model/map/<map_id>.mapbhd + .mapbdt (with loose mod override)
    let mapbhd_path = VfsPath::parse(&format!("model/map/{map_id}.mapbhd"))?;
    let mapbdt_path = VfsPath::parse(&format!("model/map/{map_id}.mapbdt"))?;
    let mapbhd = vfs
        .read_decompressed(&mapbhd_path)
        .with_context(|| format!("failed to read '{mapbhd_path}'"))?;
    let mapbdt = vfs
        .read_path(&mapbdt_path)
        .with_context(|| format!("failed to read '{mapbdt_path}'"))?;
    let map_bxf = Bxf4Archive::parse(&mapbhd, &mapbdt)
        .with_context(|| format!("failed to parse '{mapbhd_path}'"))?;

    let mut models = Vec::with_capacity(instances_by_model.len());
    let mut sorted_names: Vec<String> = instances_by_model.keys().cloned().collect();
    sorted_names.sort();

    for model_name in sorted_names {
        let instances = instances_by_model.remove(&model_name).unwrap_or_default();
        if instances.is_empty() {
            continue;
        }

        let loose_candidates = [
            format!("model/map/{map_id}/{model_name}.flver"),
            format!("model/map/{map_id}/{model_name}.flv"),
        ];
        let mut flver_bytes: Option<Vec<u8>> = None;
        for cand in &loose_candidates {
            if let Ok(vp) = VfsPath::parse(cand)
                && let Ok(bytes) = vfs.read_decompressed(&vp)
            {
                flver_bytes = Some(bytes);
                break;
            }
        }

        if flver_bytes.is_none() {
            let entry = map_bxf
                .find_entry(&format!("{map_id}/{model_name}.flv.dcx"))
                .or_else(|| map_bxf.find_entry(&format!("{model_name}.flv.dcx")))
                .or_else(|| map_bxf.find_entry(&format!("{model_name}.flv")))
                .or_else(|| map_bxf.find_entry(&format!("{model_name}.flver")));
            if let Some(e) = entry {
                flver_bytes = Some(
                    map_bxf
                        .extract_entry(e.index)
                        .with_context(|| format!("failed to extract FLVER '{model_name}'"))?
                        .into_owned(),
                );
            }
        }

        let Some(bytes) = flver_bytes else {
            warn!(model = %model_name, "MapPiece FLVER missing from mapbhd; skipping");
            continue;
        };

        let flver = Flver2::parse(&bytes)
            .with_context(|| format!("failed to decode FLVER2 '{model_name}'"))?;
        models.push(LoadedMapModel {
            model_name,
            flver,
            instances,
        });
    }

    // Load map collision meshes from model/map/h<stem>.hkxbhd + .hkxbdt (excluding h99_* killplanes)
    let mut collision_meshes = Vec::new();
    let mut map_collision_parts_loaded = 0usize;
    let mut connect_collision_parts_loaded = 0usize;
    let mut object_collision_parts_loaded = 0usize;
    let mut seen_collision_parts: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    let hkx_stem = map_collision_archive_stem(map_id);
    let hkxbhd_path = VfsPath::parse(&format!("model/map/{hkx_stem}.hkxbhd"))?;
    let hkxbdt_path = VfsPath::parse(&format!("model/map/{hkx_stem}.hkxbdt"))?;
    if let (Ok(hkxbhd), Ok(hkxbdt)) = (
        vfs.read_decompressed(&hkxbhd_path),
        vfs.read_path(&hkxbdt_path),
    ) && let Ok(hkx_bxf) = Bxf4Archive::parse(&hkxbhd, &hkxbdt)
    {
        let mut parsed_cache: HashMap<String, HkxCollisionMesh> = HashMap::new();
        for (is_connect, part) in msb
            .collisions
            .iter()
            .map(|p| (false, p))
            .chain(msb.connect_collisions.iter().map(|p| (true, p)))
        {
            if part.is_killplane_or_trigger() || part.model_name.is_empty() {
                continue;
            }
            let part_key = format!(
                "{}@{}",
                part.name.to_ascii_lowercase(),
                part.model_name.to_ascii_lowercase()
            );
            if !seen_collision_parts.insert(part_key) {
                continue;
            }
            let key = part.model_name.to_ascii_lowercase();
            let mesh = if let Some(cached) = parsed_cache.get(&key) {
                cached.clone()
            } else {
                let entry = hkx_bxf
                    .find_entry(&format!("{map_id}/{key}.hkx.dcx"))
                    .or_else(|| hkx_bxf.find_entry(&format!("{key}.hkx.dcx")))
                    .or_else(|| hkx_bxf.find_entry(&format!("{key}.hkx")));
                let Some(e) = entry else {
                    continue;
                };
                let Ok(raw) = hkx_bxf.extract_entry(e.index) else {
                    continue;
                };
                let Ok(parsed) = HkxCollisionMesh::parse(&raw) else {
                    continue;
                };
                parsed_cache.insert(key, parsed.clone());
                parsed
            };
            collision_meshes.push((mesh, part.world_matrix()));
            if is_connect {
                connect_collision_parts_loaded += 1;
            } else {
                map_collision_parts_loaded += 1;
            }
        }
    }

    // Load .msb Object colliders from model/obj/<model_name>.bnd (preferring intact <key>_h.hkx)
    let mut obj_hkx_cache: HashMap<String, Option<HkxCollisionMesh>> = HashMap::new();
    for obj_part in &msb.objects {
        let key = obj_part.model_name.to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let cached = obj_hkx_cache.entry(key.clone()).or_insert_with(|| {
            let bnd_vpath = VfsPath::parse(&format!("model/obj/{key}.bnd")).ok()?;
            let bytes = vfs.read_decompressed(&bnd_vpath).ok()?;
            let bnd = Bnd4Archive::parse(&bytes).ok()?;
            let preferred_name = format!("{key}_h.hkx");
            let mut chosen_entry = None;
            let mut fallback_entry = None;
            for entry in bnd.entries() {
                let ename = entry
                    .virtual_path
                    .as_deref()
                    .or(entry.name.as_deref())
                    .unwrap_or_default();
                let base = ename
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(ename)
                    .to_ascii_lowercase();
                if !base.ends_with(".hkx")
                    || base.starts_with("a00_")
                    || base.contains("skeleton")
                    || base.contains("cloth")
                {
                    continue;
                }
                if base == preferred_name {
                    chosen_entry = Some(entry.index);
                    break;
                }
                if base.ends_with("_h.hkx")
                    && !base.contains("_1_h")
                    && !base.contains("_2_h")
                    && fallback_entry.is_none()
                {
                    fallback_entry = Some(entry.index);
                }
            }
            let entry_idx = chosen_entry.or(fallback_entry)?;
            let raw = bnd.entry_bytes(entry_idx).ok()?;
            let parsed = HkxCollisionMesh::parse(&raw).ok()?;
            if parsed.trimeshes.is_empty() && parsed.convex_hulls.is_empty() {
                None
            } else {
                Some(parsed)
            }
        });
        if let Some(mesh) = cached {
            collision_meshes.push((mesh.clone(), obj_part.world_matrix()));
            object_collision_parts_loaded += 1;
        }
    }

    let player_assets = Some(load_player_assets(vfs)?);

    info!(
        map_id,
        unique_models = models.len(),
        placed_instances = placed_instance_count,
        textures = textures.len(),
        map_collision_parts = map_collision_parts_loaded,
        connect_collision_parts = connect_collision_parts_loaded,
        object_collision_parts = object_collision_parts_loaded,
        total_collision_meshes = collision_meshes.len(),
        has_player_assets = player_assets.is_some(),
        "loaded map scene"
    );

    let navmesh = (|| -> anyhow::Result<_> {
        let bytes =
            vfs.read_decompressed(&VfsPath::parse(&format!("map/{map_id}/{map_id}.ngp"))?)?;
        let data = ds2_formats::ngp::Ngp::parse(&bytes)?;
        info!(faces = data.faces.len(), "loaded NVG2 navigation");
        Ok(ds2_core::navmesh::NavMesh::new(data))
    })()
    .map_err(|error| warn!(%error,"navigation unavailable"))
    .ok();
    let friendly_npcs = npc::load(vfs, map_id, player_assets.as_ref()).unwrap_or_else(|error| {
        warn!(%error,"friendly NPC models unavailable");
        Vec::new()
    });
    Ok(LoadedMapScene {
        friendly_npcs,
        navmesh,
        map_id: map_id.to_owned(),
        models,
        textures,
        placed_instance_count,
        collision_meshes,
        map_collision_parts_loaded,
        connect_collision_parts_loaded,
        object_collision_parts_loaded,
        player_assets,
        enemy_assets: if map_id == crate::DEFAULT_MAP_ID {
            match EnemyAssets::load(vfs) {
                Ok(assets) => Some(assets),
                Err(error) => {
                    warn!(%error,"c1000 unavailable, skipping test enemies");
                    None
                }
            }
        } else {
            None
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skin_fallback_preserves_loaded_diffuse() {
        let mut textures = HashMap::new();
        ensure_skin_diffuse(&mut textures);
        let key = "bd_1001_m_1_d";
        assert_eq!(textures[key].mips[0].data, [195, 146, 117, 255]);
        textures.get_mut(key).unwrap().mips[0].data[0] = 99;
        ensure_skin_diffuse(&mut textures);
        assert_eq!(textures[key].mips[0].data[0], 99);
    }

    #[test]
    fn player_map_skips_partial_duplicate_and_world_channels() {
        let bundle = MorphemeBundle {
            rigs: vec![MorphemeRig::from_bone_names(vec![
                "CharacterWorldSpaceTM".into(),
                "Root".into(),
                "Hand".into(),
            ])],
            anim_to_rig_maps: vec![vec![1], vec![2, 2], vec![0, 1], vec![1, 3], vec![2, 1]],
            ..Default::default()
        };
        assert_eq!(full_channel_map(&bundle), Some([2, 1].as_slice()));
    }

    #[test]
    fn listing_reads_rig_and_only_matching_headers_from_vfs() {
        use ds2_formats::bnd4::{Bnd4WriteEntry, encode_bnd4};
        let mut rig = [0u8; 0x70];
        rig[0] = 0x18;
        rig[4] = 10;
        rig[8] = 1;
        rig[0x20] = 0x40;
        let mut clip = [0u8; 0x2c];
        clip[0x28..].copy_from_slice(&1.25f32.to_le_bytes());
        let entries = [
            (0, "c0001.nmb", rig.as_slice()),
            (7, "Idle.nsa", &[]),
            (42, r"\DashJump.nsa", clip.as_slice()),
        ]
        .map(|(id, path, payload)| Bnd4WriteEntry {
            id,
            path,
            payload,
            compress_zlib: false,
        });
        let mut source = ds2_vfs::MemorySource::new("fixture");
        source
            .insert(PLAYER_ANIBND, encode_bnd4(true, &entries))
            .unwrap();
        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, source);
        let mut output = Vec::new();
        write_player_clips(&vfs, "jump", &mut output).unwrap();
        assert_eq!(
            output,
            b"clip_id=42 clip_name=DashJump duration_sec=1.250000\n"
        );
    }

    #[test]
    fn synthetic_roles_prefer_prefix_and_reject_stance_fallbacks() {
        let mut clips = HashMap::new();
        for (prefix, id) in [("synthetic_light", 83121), ("synthetic_heavy", 89111)] {
            let clip = |duration| {
                NsaAnimationClip::from_synthetic_tracks("test", duration, 30., 0, vec![], vec![])
                    .with_clip_id(id)
            };
            clips.clear();
            for (name, duration) in [("test_41_pose", 2.), ("test_43_pose", 2.), ("short", 0.033)] {
                clips.insert(name.to_owned(), clip(duration));
            }
            assert_eq!(resolve_role(&clips, prefix, id, true), None);
            clips.insert("fallback".into(), clip(2.));
            assert_eq!(resolve_role(&clips, prefix, id, true), Some("fallback"));
            clips.insert(prefix.into(), clip(1.5).with_clip_id(-1));
            assert_eq!(resolve_role(&clips, prefix, id, true), Some(prefix));
        }
    }

    #[test]
    fn derives_texture_archive_stem_from_map_id() {
        assert_eq!(map_texture_archive_stem("m10_04_00_00"), "t10_04_00_00");
        assert_eq!(map_texture_archive_stem("M20_10_00_00"), "t20_10_00_00");
        assert_eq!(map_texture_archive_stem("custom_map"), "custom_map");
    }
}
