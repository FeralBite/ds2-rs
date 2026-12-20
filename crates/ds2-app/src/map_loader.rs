//! VFS map scene loader combining `.msb` placements, `.tpfbhd`/`.tpfbdt` textures, and
//! `.mapbhd`/`.mapbdt` `FLVER2` models.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use ds2_core::CollisionWorld;
use ds2_formats::{
    Bnd4Archive, Bxf4Archive, DUMMY_RIGHT_HAND_WEAPON, DdsImage, Flver2, HkxCollisionMesh, MsbFile,
    NsaAnimationClip, TpfPackage, map_collision_archive_stem,
};
use ds2_mod::ModEngine;
use ds2_render::SceneModelInput;
use ds2_vfs::{VfsPath, VirtualFileSystem};
use glam::Mat4;
use tracing::{debug, info, warn};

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
    /// map collision meshes.
    pub fn build_collision_world(&self) -> CollisionWorld {
        let mut world = CollisionWorld::new();
        for (mesh, xform) in &self.collision_meshes {
            world.add_hkx_collision(mesh, *xform);
        }
        world.step();
        world
    }
}

/// Loaded player master skeleton, armor parts, right-hand weapon, and Morpheme `.nsa` clips.
#[derive(Debug, Clone)]
pub struct LoadedPlayerAssets {
    pub skeleton: Flver2,
    pub parts: Vec<(String, Flver2)>,
    pub right_weapon: Option<(String, Flver2)>,
    pub textures: HashMap<String, DdsImage>,
    pub clips: HashMap<String, NsaAnimationClip>,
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

    /// Evaluates bone transforms for `clip_name` at `time_sec`, returning
    /// `(master_animated_world, per_part_skin_palettes, right_hand_socket_local)`.
    pub fn evaluate_pose(
        &self,
        clip_name: Option<&str>,
        time_sec: f32,
    ) -> (Vec<Mat4>, Vec<Vec<Mat4>>, Option<Mat4>) {
        let mut locals: Vec<Mat4> = self
            .skeleton
            .bones
            .iter()
            .map(|b| b.local_matrix())
            .collect();
        if let Some(name) = clip_name
            && let Some(clip) = self.clips.get(name)
        {
            let t = if clip.duration > 0.0 {
                time_sec.rem_euclid(clip.duration)
            } else {
                0.0
            };
            for (bi, local) in locals.iter_mut().enumerate() {
                if let Some(track) = clip.tracks.iter().find(|tr| tr.bone_index == bi)
                    && let Some((pos, rot)) = clip.sample_bone_local(bi, t)
                {
                    let bone = &self.skeleton.bones[bi];
                    let final_pos = if track.translations.is_empty() {
                        bone.translation
                    } else {
                        pos
                    };
                    let final_rot = if track.rotations.is_empty() {
                        bone.local_rotation_quat()
                    } else {
                        rot
                    };
                    *local =
                        Mat4::from_scale_rotation_translation(bone.scale, final_rot, final_pos);
                }
            }
        }
        let world_bones = self.skeleton.compute_world_bones_from_local(&locals);
        let palettes = self
            .parts
            .iter()
            .map(|(_name, part)| {
                part.retarget_skinning_from_master(&self.skeleton.bones, &world_bones)
            })
            .collect();
        let right_socket = self
            .skeleton
            .socket_world_matrix(DUMMY_RIGHT_HAND_WEAPON, &world_bones);
        (world_bones, palettes, right_socket)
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
    for part_path in [
        "model/parts/head/hd_1010_m.bnd",
        "model/parts/body/bd_1010_m.bnd",
        "model/parts/arm/am_1010_m.bnd",
        "model/parts/leg/lg_1010_m.bnd",
    ] {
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
                        parts.push((entry_name.to_owned(), flver));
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
        }
    }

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

    let mut clips = HashMap::new();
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
            if lower.ends_with(".nsa")
                && let Ok(raw) = bnd.entry_bytes(entry.index)
            {
                let stem = entry_name
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(entry_name)
                    .trim_end_matches(".nsa");
                if let Ok(clip) = NsaAnimationClip::parse(stem, &raw) {
                    clips.insert(stem.to_owned(), clip);
                }
            }
        }
    }

    Ok(LoadedPlayerAssets {
        skeleton,
        parts,
        right_weapon,
        textures,
        clips,
        bind_pose,
        inverse_bind,
    })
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
    let hkx_stem = map_collision_archive_stem(map_id);
    let hkxbhd_path = VfsPath::parse(&format!("model/map/{hkx_stem}.hkxbhd"))?;
    let hkxbdt_path = VfsPath::parse(&format!("model/map/{hkx_stem}.hkxbdt"))?;
    if let (Ok(hkxbhd), Ok(hkxbdt)) = (
        vfs.read_decompressed(&hkxbhd_path),
        vfs.read_path(&hkxbdt_path),
    ) && let Ok(hkx_bxf) = Bxf4Archive::parse(&hkxbhd, &hkxbdt)
    {
        let mut parsed_cache: HashMap<String, HkxCollisionMesh> = HashMap::new();
        for part in &msb.collisions {
            if part.is_killplane_or_trigger() || part.model_name.is_empty() {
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
        }
    }

    let player_assets = load_player_assets(vfs).ok();

    info!(
        map_id,
        unique_models = models.len(),
        placed_instances = placed_instance_count,
        textures = textures.len(),
        collision_meshes = collision_meshes.len(),
        has_player_assets = player_assets.is_some(),
        "loaded map scene"
    );

    Ok(LoadedMapScene {
        map_id: map_id.to_owned(),
        models,
        textures,
        placed_instance_count,
        collision_meshes,
        player_assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_texture_archive_stem_from_map_id() {
        assert_eq!(map_texture_archive_stem("m10_04_00_00"), "t10_04_00_00");
        assert_eq!(map_texture_archive_stem("M20_10_00_00"), "t20_10_00_00");
        assert_eq!(map_texture_archive_stem("custom_map"), "custom_map");
    }
}
