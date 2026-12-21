//! VFS map scene loader combining `.msb` placements, `.tpfbhd`/`.tpfbdt` textures, and
//! `.mapbhd`/`.mapbdt` `FLVER2` models.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use ds2_core::CollisionWorld;
use ds2_formats::{
    Bnd4Archive, Bxf4Archive, DUMMY_RIGHT_HAND_WEAPON, DdsImage, Flver2, HkxCollisionMesh,
    MorphemeBundle, MorphemeRig, MsbFile, NsaAnimationClip, TpfPackage, map_collision_archive_stem,
    morpheme::{LocalTransform, SkinBinding},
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
pub const CLIP_ID_FAST_ROLL: i32 = 593;
pub const CLIP_ID_FAT_ROLL: i32 = 594;
pub const CLIP_ID_BACKSTEP: i32 = 767;

/// SotFS prologue starter equipment: **Imported Set** (`c0001` base rig).
const IMPORTED_SET_PARTS: &[(&str, u32, &str)] = &[
    (
        "Imported Hood",
        21_100_100,
        "model/parts/head/hd_1100_m.bnd",
    ),
    (
        "Imported Tunic",
        21_100_101,
        "model/parts/body/bd_1100_m.bnd",
    ),
    (
        "Imported Manchettes",
        21_100_102,
        "model/parts/arm/am_1100_m.bnd",
    ),
    (
        "Imported Trousers",
        21_100_103,
        "model/parts/leg/lg_1100_m.bnd",
    ),
];
const BASE_FACE_PART: (&str, u32, &str) = ("Base Face", 1001, "model/parts/face/fg_1001_m.bnd");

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
    pub attack: Option<String>,
}

/// Decoded map model ready for GPU upload along with all `.msb` placement transforms.
#[derive(Debug, Clone)]
pub struct LoadedMapModel {
    pub model_name: String,
    pub flver: Flver2,
    pub instances: Vec<Mat4>,
}

/// Complete decoded map scene loaded from `DS2_GAME_DIR` + mods via `ds2-vfs`.
#[derive(Debug, Clone)]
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

/// Loaded player master skeleton, armor parts, right-hand weapon, Morpheme rig, and `.nsa` clips.
#[derive(Debug, Clone)]
pub struct LoadedPlayerAssets {
    pub skeleton: Flver2,
    pub rig: Option<MorphemeRig>,
    pub reconstructed_bind: bool,
    rig_inverse_bind: Vec<Mat4>,
    master_binding: Option<SkinBinding>,
    part_bindings: Vec<SkinBinding>,
    pub anim_to_rig: Option<Vec<u16>>,
    pub parts: Vec<(String, Flver2)>,
    pub loaded_part_ids: Vec<(String, u32)>,
    pub right_weapon: Option<(String, Flver2)>,
    pub textures: HashMap<String, DdsImage>,
    pub clips: HashMap<String, NsaAnimationClip>,
    pub clips_by_id: HashMap<i32, String>,
    pub resolved_clips: ResolvedPlayerClips,
    pub bind_pose: Vec<Mat4>,
    pub inverse_bind: Vec<Mat4>,
}

impl LoadedPlayerAssets {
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
        self.evaluate_rig_pose(&self.sample_pose(clip_name, time_sec, looping))
    }

    pub fn sample_pose(&self, name: Option<&str>, time: f32, looping: bool) -> Vec<LocalTransform> {
        let Some(rig) = &self.rig else { return vec![] };
        match name.and_then(|n| self.clips.get(n)) {
            Some(clip) => rig.sample_pose(self.anim_to_rig.as_deref(), clip, time, looping),
            None => rig.bind_pose.clone(),
        }
    }

    pub fn evaluate_rig_pose(
        &self,
        pose: &[LocalTransform],
    ) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        let (Some(rig), Some(master)) = (&self.rig, &self.master_binding) else {
            return self.evaluate_t_pose();
        };
        let deltas = rig.deltas(pose, &self.rig_inverse_bind);
        let world_bones = master.world(&deltas, &self.bind_pose);
        let palettes = self
            .part_bindings
            .iter()
            .map(|binding| binding.palette(&deltas))
            .collect();
        let right_socket = self
            .skeleton
            .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &world_bones);
        (world_bones, palettes, right_socket)
    }

    /// Returns identity skin matrices for every part so bind-pose alignment can be inspected
    /// independently of animation tracks (`T` key / `--t-pose`).
    pub fn evaluate_t_pose(&self) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        let palettes = self
            .parts
            .iter()
            .map(|(_name, part)| vec![Mat4::IDENTITY; part.bones.len()])
            .collect();
        let right_socket = self
            .skeleton
            .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &self.bind_pose);
        (self.bind_pose.clone(), palettes, right_socket)
    }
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
    let inverse_bind = skeleton.compute_inverse_bind_pose_matrices();

    let mut textures = HashMap::new();
    let mut parts = Vec::new();
    let mut loaded_part_ids = Vec::new();

    if !skeleton.meshes.is_empty() {
        parts.push(("c0001.flv".to_owned(), skeleton.clone()));
        loaded_part_ids.push(("Base Rig Mesh".to_owned(), 1));
    }

    for &(label, part_id, part_path) in IMPORTED_SET_PARTS
        .iter()
        .chain(std::iter::once(&BASE_FACE_PART))
    {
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
                        && let Ok(flver) = Flver2::parse(&raw)
                    {
                        info!(
                            set = "Imported Set",
                            part_id,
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
                part_id,
                label,
                bnd_path = part_path,
                "player part missing from VFS"
            );
        }
    }

    info!(
        loaded_parts = ?loaded_part_ids,
        "player starter equipment summary"
    );

    let mut right_weapon = None;
    for wp_path in [
        "model/parts/weapon/wp_1000_m.bnd",
        "model/parts/weapon/wp_1010_m.bnd",
    ] {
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
                if (lower.ends_with(".flv") || lower.ends_with(".flver")) && right_weapon.is_none()
                {
                    if let Ok(raw) = bnd.entry_bytes(entry.index)
                        && let Ok(flver) = Flver2::parse(&raw)
                    {
                        right_weapon = Some((entry_name.to_owned(), flver));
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
            if right_weapon.is_some() {
                break;
            }
        }
    }

    let mut rig = None;
    let mut anim_to_rig = None;
    let mut clips = HashMap::new();
    let mut clips_by_id = HashMap::new();
    if let Ok(vp) = VfsPath::parse("morpheme4/chr/c0001.anibnd.dcx")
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
                if let Some(first_rig) = bundle.rigs.iter().find(|r| {
                    r.bone_names.len() == r.parent_indices.len()
                        && r.bone_names
                            .first()
                            .is_some_and(|name| name == "CharacterWorldSpaceTM")
                }) {
                    info!(
                        nmb = entry_name,
                        rig_bones = first_rig.bone_names.len(),
                        anim_to_rig_maps = bundle.anim_to_rig_maps.len(),
                        "parsed Morpheme AnimRigDef"
                    );
                    rig = Some(first_rig.clone());
                }
                anim_to_rig = bundle.anim_to_rig_maps.into_iter().find(|map| {
                    rig.as_ref().is_some_and(|r| {
                        map.len() + 1 == r.bone_names.len()
                            && (1..r.bone_names.len()).all(|i| map.contains(&(i as u16)))
                    })
                });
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

    let reconstructed_bind = rig.as_ref().is_some_and(|r| r.bind_pose.is_empty());
    if let Some(rig) = &mut rig {
        if rig.bind_pose.is_empty() {
            warn!("NMB bind streams unavailable, reconstructing rig locals from c0001.flv");
        }
        rig.complete_bind_pose(&skeleton);
    }
    let mut assets = LoadedPlayerAssets {
        reconstructed_bind,
        rig_inverse_bind: rig
            .as_ref()
            .map(MorphemeRig::inverse_bind_world)
            .unwrap_or_default(),
        master_binding: rig.as_ref().map(|r| SkinBinding::new(r, &skeleton)),
        part_bindings: rig
            .iter()
            .flat_map(|r| parts.iter().map(move |(_, part)| SkinBinding::new(r, part)))
            .collect(),
        skeleton,
        rig,
        anim_to_rig,
        parts,
        loaded_part_ids,
        right_weapon,
        textures,
        clips,
        clips_by_id,
        resolved_clips: ResolvedPlayerClips::default(),
        bind_pose,
        inverse_bind,
    };

    let resolve_and_log = |role: &str, id: i32, prefixes: &[&str]| -> Option<String> {
        let found = assets
            .find_clip_by_id_or_prefixes(id, prefixes)
            .map(str::to_owned);
        if let Some(name) = &found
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
            warn!(
                role,
                target_id = id,
                "failed to resolve c0001 Morpheme animation clip"
            );
        }
        found
    };

    assets.resolved_clips = ResolvedPlayerClips {
        idle: resolve_and_log("Idle", CLIP_ID_IDLE, &["a00_00_0000"]),
        walk: resolve_and_log("Walk", CLIP_ID_WALK, &["a00_03_0010", "a00_03_5010"]),
        jog: resolve_and_log("Jog", CLIP_ID_JOG, &["a00_04_0010", "a00_04_5010"]),
        sprint: resolve_and_log("Sprint", CLIP_ID_SPRINT, &["a00_05_0010", "a00_05_5010"]),
        fast_roll: resolve_and_log("FastRoll", CLIP_ID_FAST_ROLL, &["a00_12_0021"]),
        fat_roll: resolve_and_log("FatRoll", CLIP_ID_FAT_ROLL, &["a00_12_0020", "a00_12_0021"]),
        backstep: resolve_and_log(
            "Backstep",
            CLIP_ID_BACKSTEP,
            &["a00_11_0031", "a00_11_0051"],
        ),
        attack: assets
            .find_clip_by_prefixes(&["a20_01_0022", "a00_00_0000"])
            .map(str::to_owned),
    };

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

    let player_assets = load_player_assets(vfs).ok();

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

    Ok(LoadedMapScene {
        map_id: map_id.to_owned(),
        models,
        textures,
        placed_instance_count,
        collision_meshes,
        map_collision_parts_loaded,
        connect_collision_parts_loaded,
        object_collision_parts_loaded,
        player_assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires DS2_GAME_DIR"]
    fn retail_rig_bind_matches_yzx_reference_and_roll_is_rigid() -> anyhow::Result<()> {
        let root = crate::resolve_game_dir(std::env::var_os(crate::DS2_GAME_DIR_ENV))?;
        let (vfs, _) = mount_vfs_with_mods(&root)?;
        let assets = load_player_assets(&vfs)?;
        let rig = assets.rig.as_ref().context("missing c0001 rig")?;
        assert!(!assets.reconstructed_bind);
        let bind = rig.world_pose(&rig.bind_pose);
        assert_eq!(bind.len(), 59);
        for name in ["L_Thigh", "L_Calf", "L_Foot", "L_UpperArm", "L_Forearm"] {
            let r = rig
                .bone_names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(name))
                .context(name)?;
            let f = assets
                .skeleton
                .bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case(name))
                .context(name)?;
            assert!(
                bind[r].abs_diff_eq(assets.bind_pose[f], 1e-3),
                "{name} bind mismatch"
            );
        }
        let name = assets
            .resolved_clips
            .fast_roll
            .as_deref()
            .context("missing FastRoll")?;
        let (_, palettes, _) =
            assets.evaluate_pose_mode(Some(name), assets.clips[name].duration * 0.5, false);
        for palette in palettes {
            for matrix in palette {
                assert!((matrix.determinant() - 1.).abs() < 1e-3);
            }
        }
        Ok(())
    }

    #[test]
    fn derives_texture_archive_stem_from_map_id() {
        assert_eq!(map_texture_archive_stem("m10_04_00_00"), "t10_04_00_00");
        assert_eq!(map_texture_archive_stem("M20_10_00_00"), "t20_10_00_00");
        assert_eq!(map_texture_archive_stem("custom_map"), "custom_map");
    }
}
