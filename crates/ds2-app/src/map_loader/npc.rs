//! Talk-owned placements share immutable assets, but each runs its own startup graph.
use super::*;
use anyhow::{Result, ensure};
use ds2_core::{
    equipment::{ArmorParamRecord, WeaponParamRecord, mirrored_grip},
    ezstate::{GeneratorLocation, MapScripts},
    morpheme_runtime::MorphemeRuntime,
};
use ds2_formats::{
    DUMMY_LEFT_HAND_WEAPON, ParamFile, RegulationKeyConfig, morpheme_network::MorphemeNetwork,
    unwrap_regulation_ctr,
};
use gear::{part_path_for_gender, row};
use glam::{EulerRot, Quat, Vec3};
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq)]
pub struct NpcPlacementSpec {
    pub generator_id: u32,
    pub regist_id: u32,
    pub enemy_id: u32,
    pub location: GeneratorLocation,
    pub start_up_state_type: u8,
    pub visual: NpcVisualSpec,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NpcVisualSpec {
    HumanoidParts {
        npc_status_id: u32,
        skin_tint: [f32; 3],
        gender: u8,
        face_type: u8,
        face_id: Option<u16>,
        head_armor_set: Option<u32>,
        body_armor_set: Option<u32>,
        arm_armor_set: Option<u32>,
        leg_armor_set: Option<u32>,
        face_hair_display_mask: u64,
        hide_face: bool,
        hide_hair: bool,
        right_weapon: Option<NpcHandEquipSpec>,
        left_weapon: Option<NpcHandEquipSpec>,
    },
    BespokeRig {
        model_id: u32,
        anim_id: u32,
        base_display_mask: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NpcHandEquipSpec {
    pub weapon_id: u32,
    pub model_id: u32,
    pub is_shield: bool,
}

pub struct NpcTables<'a> {
    pub items: Option<&'a std::collections::BTreeMap<u32, ds2_core::equipment::ItemParamRecord>>,
    pub generators: &'a ParamFile,
    pub registrations: &'a ParamFile,
    pub enemy_culling: Option<&'a ParamFile>,
    pub enemies: &'a ParamFile,
    pub status: &'a ParamFile,
    pub armor: &'a ParamFile,
    pub masks: &'a ParamFile,
    pub weapons: &'a ParamFile,
}

fn int(r: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(r[at..at + 4].try_into().expect("validated row width"))
}

pub fn resolve_friendly_npc_specs(
    scripts: &MapScripts,
    t: &NpcTables<'_>,
) -> Vec<NpcPlacementSpec> {
    let armor_def = ArmorParamRecord::sotfs_paramdef();
    let weapon_def = WeaponParamRecord::sotfs_paramdef();
    let armor = |id: i32| {
        let id = u32::try_from(id).ok().filter(|&i| i > 0)?;
        // NPC status may reference an ArmorParam row directly. Check the
        // reverse item link too so bare-body placeholders never act as helmets.
        let key = if t.armor.table().find_row(id).is_some() {
            if t.items.is_some_and(|items| {
                items
                    .values()
                    .any(|d| d.armor_param_id == id as i32 && d.internal_armor())
            }) {
                return None;
            }
            id
        } else if let Some(item) = t.items.and_then(|items| items.get(&id)) {
            if item.internal_armor() {
                return None;
            }
            u32::try_from(item.armor_param_id).ok()?
        } else {
            id
        };
        let r = t.armor.decode_row(key, &armor_def).ok()?;
        let set = r.req_u32("Armor Set ID").ok()?;
        if set == 0 {
            return None;
        }
        Some((set, r.req_u32("Equip Interfere ID").ok()))
    };
    let weapon = |id: i32| {
        let weapon_id = u32::try_from(id).ok()?;
        let weapon_id = if let Some(item) = t.items.and_then(|items| items.get(&weapon_id)) {
            if item.internal_weapon() {
                return None;
            }
            u32::try_from(item.weapon_param_id).ok()?
        } else {
            weapon_id
        };
        let r = t.weapons.decode_row(weapon_id, &weapon_def).ok()?;
        let model_id = u32::try_from(r.req_i32("Weapon Model ID").ok()?).ok()?;
        // The VFS resolves weapon vs shield when the part is mounted.
        (model_id > 0).then_some(NpcHandEquipSpec {
            weapon_id,
            model_id,
            is_shield: false,
        })
    };
    scripts
        .talk_generators()
        .into_iter()
        .filter_map(|generator_id| {
            let location = *scripts.locations.get(&generator_id)?;
            let regist_id = int(row(t.generators, generator_id, 12).ok()?, 8)
                .try_into()
                .ok()?;
            let reg = row(t.registrations, regist_id, 16).ok()?;
            if int(reg, 4) < 0 && int(reg, 8) < 0 {
                return None;
            }
            let enemy_id = int(reg, 0).try_into().ok()?;
            let enemy = row(t.enemies, enemy_id, 0x69)
                .or_else(|_| row(t.enemies, enemy_id, 0x24))
                .ok()?;
            let model_id = u32::try_from(int(enemy, 0)).ok()?;
            if model_id == 0 || int(enemy, 20) == 1 {
                return None;
            }
            let visual = if model_id == 1 && int(enemy, 16) >= 0 {
                let npc_status_id = int(enemy, 16) as u32;
                let s = row(t.status, npc_status_id, 0x94).ok()?;
                let head = armor(int(s, 0x84));
                let mask = head
                    .and_then(|(_, key)| row(t.masks, key?, 72).ok())
                    .unwrap_or_default();
                let (hide_face, hide_hair) = gear::helmet_mask(mask);
                NpcVisualSpec::HumanoidParts {
                    face_hair_display_mask: gear::helmet_face_hair_display_mask(mask),
                    npc_status_id,
                    skin_tint: [1.; 3],
                    gender: s[0],
                    face_type: s[3],
                    face_id: i16::from_le_bytes([s[4], s[5]]).try_into().ok(),
                    head_armor_set: head.map(|h| h.0),
                    body_armor_set: armor(int(s, 0x88)).map(|a| a.0),
                    arm_armor_set: armor(int(s, 0x8c)).map(|a| a.0),
                    leg_armor_set: armor(int(s, 0x90)).map(|a| a.0),
                    hide_face,
                    hide_hair,
                    right_weapon: weapon(int(s, 0x6c)),
                    left_weapon: weapon(int(s, 0x78)),
                }
            } else {
                let anim = int(enemy, 4);
                let mut base_display_mask = 1u64;
                let preset = usize::from(reg[13]) * 8;
                let groups = enemy
                    .get(0x2c..0x30)
                    .and_then(|_| {
                        row(t.enemy_culling?, int(enemy, 0x2c).try_into().ok()?, 128).ok()
                    })
                    .and_then(|r| r.get(preset..preset + 8));
                for &g in enemy.get(0x64..=0x68).into_iter().chain(groups).flatten() {
                    if (1..64).contains(&g) {
                        base_display_mask |= 1 << g;
                    }
                }
                NpcVisualSpec::BespokeRig {
                    model_id,
                    base_display_mask,
                    anim_id: if anim > 0 { anim as u32 } else { model_id },
                }
            };
            Some(NpcPlacementSpec {
                generator_id,
                regist_id,
                enemy_id,
                location,
                start_up_state_type: reg[12],
                visual,
            })
        })
        .collect()
}

impl NpcVisualSpec {
    fn resolve_skin_tint(
        &mut self,
        skins: Option<&ParamFile>,
        sample: impl FnOnce(Vec3) -> Option<[f32; 3]>,
    ) {
        if let NpcVisualSpec::HumanoidParts {
            npc_status_id,
            skin_tint,
            ..
        } = self
            && let Some(offset) = skins.and_then(|s| skin_offsets(s, *npc_status_id))
            && let Some(tint) = sample(offset)
        {
            *skin_tint = tint;
        }
    }

    pub fn skin_tint(&self) -> [f32; 3] {
        match self {
            Self::HumanoidParts { skin_tint, .. } => *skin_tint,
            Self::BespokeRig { .. } => [1.; 3],
        }
    }
}

// NpcPlayerSkinParam is keyed by status row, independently of the face model.
// The three signed floats follow a four-byte header.
fn skin_offsets(skins: &ParamFile, id: u32) -> Option<Vec3> {
    let bytes = row(skins, id, 16).ok()?;
    let rgb = Vec3::from_array(
        [4, 8, 12].map(|i| f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap())),
    );
    rgb.is_finite().then_some(rgb)
}

// Sample a small mip at the actual mesh UVs. A channel median limits the
// influence of eyes, lips, shadows and unused atlas space.
fn diffuse_median(dds: &DdsImage, uvs: impl Iterator<Item = glam::Vec2>) -> Option<Vec3> {
    let index = dds
        .mips
        .iter()
        .position(|m| m.width.max(m.height) <= 128)
        .unwrap_or(0);
    let mip = dds.mips.get(index)?;
    let pixels = dds.decode_mip_to_rgba8(index).ok()?;
    let mut channels = [vec![], vec![], vec![]];
    for uv in uvs.filter(|uv| uv.is_finite()) {
        let coord = |u: f32, size: u32| {
            ((u.rem_euclid(1.) * size as f32) as usize).min(size.saturating_sub(1) as usize)
        };
        let i = 4 * (coord(uv.y, mip.height) * mip.width as usize + coord(uv.x, mip.width));
        for (channel, &value) in channels.iter_mut().zip(pixels.get(i..i + 3)?) {
            channel.push(value);
        }
    }
    if channels[0].is_empty() {
        return None;
    }
    Some(Vec3::from_array(channels.map(|mut c| {
        let mid = c.len() / 2;
        f32::from(*c.select_nth_unstable(mid).1) / 255.
    })))
}

fn linear_tint(base: Vec3, offset: Vec3, face: Option<Vec3>) -> [f32; 3] {
    let linear = |s: f32| {
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    // Estimate the signed adjustment in diffuse (sRGB) space, then scale
    // linear albedo so local texture detail survives the correction.
    let target = if offset == Vec3::ZERO {
        face.unwrap_or(base)
    } else {
        (base + offset).clamp(Vec3::ZERO, Vec3::ONE)
    };
    std::array::from_fn(|i| {
        if base[i] > 0. {
            linear(target[i]) / linear(base[i])
        } else {
            1.
        }
    })
}

impl NpcVisual {
    fn skin_tint(&self, offset: Vec3) -> Option<[f32; 3]> {
        let sample = |face: bool| {
            self.parts
                .iter()
                .flat_map(|part| {
                    part.mesh.meshes.iter().filter_map(move |mesh| {
                        let mat = part.mesh.materials.get(mesh.material_index)?;
                        let matches = if face {
                            filename(&mat.mtd_path)
                                .to_ascii_lowercase()
                                .starts_with("npcface[")
                        } else {
                            ds2_render::pipeline::uses_shared_skin(mat)
                        };
                        if !matches {
                            return None;
                        }
                        let (stem, scale) = mat.diffuse_layer(false)?;
                        let dds = part
                            .textures
                            .get(&stem)
                            .or_else(|| self.common.get(&stem))?;
                        Some((mesh, scale, dds))
                    })
                })
                .max_by_key(|(mesh, _, _)| mesh.vertices.len())
                .and_then(|(mesh, scale, dds)| {
                    diffuse_median(dds, mesh.vertices.iter().map(|v| v.uv0 * scale))
                })
        };
        let base = sample(false)?;
        let face = if offset == Vec3::ZERO {
            sample(true)
        } else {
            None
        };
        Some(linear_tint(base, offset, face))
    }
}

impl NpcPlacementSpec {
    pub fn world_matrix(&self, collision: &CollisionWorld) -> Mat4 {
        let mut pos = self.location.position;
        let origin = pos + Vec3::Y * 0.4;
        if self.location.inherit_instance_id == 0
            && self.start_up_state_type <= 1
            && let Some((distance, normal)) = collision.cast_ray_normal(origin, Vec3::NEG_Y, 0.85)
            && normal.y >= 0.7
            && (origin.y - distance - pos.y).abs() <= 0.35
        {
            pos.y = origin.y - distance;
        }
        let r = self.location.rotation_deg;
        Mat4::from_rotation_translation(
            Quat::from_euler(
                EulerRot::YXZ,
                r.y.to_radians() + std::f32::consts::PI,
                r.x.to_radians(),
                r.z.to_radians(),
            ),
            pos,
        )
    }
}

fn read(vfs: &VirtualFileSystem, path: &str) -> Result<Vec<u8>> {
    Ok(vfs.read_decompressed(&VfsPath::parse(path)?)?)
}

fn animation_path(id: u32) -> String {
    format!("morpheme4/chr/c{id:04}.anibnd.dcx")
}

#[derive(Debug)]
enum Clips {
    Player {
        clips: Arc<HashMap<String, NsaAnimationClip>>,
        names: Arc<HashMap<i32, String>>,
    },
    Archive {
        bytes: Vec<u8>,
        entries: HashMap<u32, OnceLock<Option<NsaAnimationClip>>>,
    },
}

impl Clips {
    fn get(&self, id: u32) -> Option<&NsaAnimationClip> {
        let key = i32::try_from(id).ok()?;
        match self {
            Self::Player { clips, names } => clips.get(names.get(&key)?),
            Self::Archive { bytes, entries } => entries
                .get(&id)?
                .get_or_init(|| {
                    let bnd = Bnd4Archive::parse(bytes).ok()?;
                    let e = bnd.find_entry_by_id(key)?;
                    Some(
                        NsaAnimationClip::parse(
                            e.name.as_deref().unwrap_or_default(),
                            &bnd.entry_bytes(e.index).ok()?,
                        )
                        .ok()?
                        .with_clip_id(key),
                    )
                })
                .as_ref(),
        }
    }
}

#[derive(Debug)]
struct DrawMaskEvent {
    start: f32,
    end: f32,
    group: u8,
    visible: bool,
}
impl DrawMaskEvent {
    fn parse(event: &ds2_formats::timeact::TimeActEvent<'_>) -> Option<Self> {
        let &[group, visible, ..] = event.args.0 else {
            return None;
        };
        (event.kind == 2501 && group < 64).then_some(Self {
            start: event.start,
            end: event.end,
            group,
            visible: visible != 0,
        })
    }
    fn evaluate(mut mask: u64, events: &[Self], elapsed: f32) -> u64 {
        for e in events {
            if e.start <= elapsed && elapsed <= e.end {
                if e.visible {
                    mask |= 1 << e.group;
                } else {
                    mask &= !(1 << e.group);
                }
            }
        }
        mask
    }
}
type DrawTracks = HashMap<i32, Vec<DrawMaskEvent>>;
fn draw_tracks(
    vfs: &VirtualFileSystem,
    id: u32,
    bundle: &MorphemeBundle,
    raw: &[u8],
    binder: &Bnd4Archive,
) -> Result<DrawTracks> {
    use ds2_formats::timeact::{TimeActBank, clip_tracks, resolve_tracks};
    let bytes = read(vfs, &format!("timeact/chr/c{id:04}00_pl.tae"))?;
    let bank = TimeActBank::parse(&bytes)?;
    let timelines: HashMap<_, _> = bank.timelines.iter().map(|t| (t.id, t)).collect();
    let tracks = resolve_tracks(&bank, clip_tracks(bundle, raw), binder);
    Ok(tracks
        .into_iter()
        .filter_map(|(clip, b)| {
            let events: Vec<_> = timelines
                .get(&b.timeline)?
                .events
                .iter()
                .filter_map(DrawMaskEvent::parse)
                .collect();
            (!events.is_empty()).then_some((clip, events))
        })
        .collect())
}

#[derive(Debug)]
struct Animation {
    draw_tracks: DrawTracks,
    graph: MorphemeRuntime,
    rig: Arc<MorphemeRig>,
    channels: Option<Vec<u16>>,
    inverse: Vec<Mat4>,
    clips: Clips,
    idle: Option<u32>,
}

// Some NPC networks have unconnected feather blends. The general parser
// requires a weight input. Decode only these nodes as opaque so startup
// selection can traverse their base child, preserving the original type.
fn npc_network(bundle: &MorphemeBundle, raw: &[u8]) -> Result<MorphemeNetwork> {
    let error = match MorphemeNetwork::parse(bundle, raw) {
        Ok(network) => return Ok(network),
        Err(error) => error,
    };
    let chunk = bundle
        .chunks
        .iter()
        .find(|c| c.asset_type == 10)
        .context("missing NetworkDef")?;
    let net = raw
        .get(chunk.payload_offset..)
        .and_then(|r| r.get(..chunk.payload_size))
        .context("invalid NetworkDef")?;
    let offset = |at: usize| -> Option<usize> {
        usize::try_from(u64::from_le_bytes(
            net.get(at..)?.get(..8)?.try_into().ok()?,
        ))
        .ok()
    };
    let table = offset(152).context("missing node offsets")?;
    let count = u32::from_le_bytes(net[144..148].try_into()?) as usize;
    ensure!(count <= u16::MAX as usize, "invalid node count");
    let mut projected = raw.to_vec();
    let mut opaque = Vec::new();
    for i in 0..count {
        let start = offset(table.checked_add(i * 8).context("node offset overflow")?)
            .context("invalid node offset")?;
        let node = net
            .get(start..)
            .and_then(|n| n.get(..18))
            .context("invalid node header")?;
        if node[..4] == 114u32.to_le_bytes() && node[14] == 0 && node[10..12] == 2u16.to_le_bytes()
        {
            let at = chunk.payload_offset + start;
            projected[at..at + 4].fill(0);
            opaque.push(i);
        }
    }
    if opaque.is_empty() {
        return Err(error.into());
    }
    let mut network = MorphemeNetwork::parse(bundle, &projected)?;
    for i in opaque {
        network.nodes[i].type_id = 114;
    }
    Ok(network)
}

impl Animation {
    fn start(&self, rt: &mut MorphemeRuntime, startup: u8) {
        rt.enter_startup(startup);
        if rt
            .playback
            .as_ref()
            .is_some_and(|p| self.clips.get(p.selection.clip).is_none())
        {
            rt.enter_startup(0);
        }
        if rt
            .playback
            .as_ref()
            .is_none_or(|p| self.clips.get(p.selection.clip).is_none())
            && let Some(id) = self.idle
        {
            rt.enter_idle_clip(id);
        }
    }

    fn load(vfs: &VirtualFileSystem, id: u32) -> Result<Self> {
        let bytes = read(vfs, &animation_path(id))?;
        let bnd = Bnd4Archive::parse(&bytes)?;
        let raw = bnd.entry_bytes_by_path(&format!("c{id:04}.nmb"))?;
        let bundle = MorphemeBundle::parse_simple_bundle(&raw)?;
        let network = npc_network(&bundle, &raw)?;
        let draw_tracks = draw_tracks(vfs, id, &bundle, &raw, &bnd).unwrap_or_default();
        let channels = full_channel_map(&bundle).map(<[u16]>::to_vec);
        let rig = Arc::new(bundle.rigs.into_iter().next().context("missing rig")?);
        let inverse = rig.inverse_bind().context("invalid rig bind pose")?;
        let entries = network
            .clips
            .keys()
            .map(|&id| (id, OnceLock::new()))
            .collect();
        Ok(Self {
            draw_tracks,
            idle: network.nodes.iter().find_map(|node| {
                if let ds2_formats::morpheme_network::Kind::Leaf {
                    clip,
                    looping: true,
                    ..
                } = node.kind
                    && node.name.rsplit('|').next()?.eq_ignore_ascii_case("Idle")
                {
                    Some(clip)
                } else {
                    None
                }
            }),
            graph: MorphemeRuntime::new(network),
            rig,
            channels,
            inverse,
            clips: Clips::Archive { bytes, entries },
        })
    }
}

#[derive(Debug)]
struct BaseRig {
    skeleton: Arc<Flver2>,
    bind: Vec<Mat4>,
    slots: Vec<Option<usize>>,
    animation: Option<Animation>,
}

impl BaseRig {
    fn humanoid(vfs: &VirtualFileSystem, player: Option<&LoadedPlayerAssets>) -> Result<Self> {
        if let Some(p) = player
            && let Some(rig) = &p.rig
        {
            return Ok(Self {
                skeleton: p.skeleton.clone(),
                bind: p.bind_pose.clone(),
                slots: p.skeleton_slots.clone(),
                animation: Some(Animation {
                    draw_tracks: Default::default(),
                    idle: p
                        .resolved_clips
                        .idle
                        .as_ref()
                        .and_then(|name| p.clips.get(name))
                        .and_then(|clip| clip.clip_id)
                        .and_then(|id| id.try_into().ok()),
                    graph: MorphemeRuntime::from_shared(p.graph.network.clone()),
                    rig: rig.clone(),
                    channels: p.anim_to_rig.clone(),
                    inverse: p.rig_inverse_bind.clone(),
                    clips: Clips::Player {
                        clips: p.clips.clone(),
                        names: p.clips_by_id.clone(),
                    },
                }),
            });
        }
        let bytes = read(vfs, "model/chr/c0001.bnd")?;
        let bnd = Bnd4Archive::parse(&bytes)?;
        let skeleton = Arc::new(Flver2::parse(&bnd.entry_bytes_by_path("c0001.flv")?)?);
        Ok(Self::new(skeleton, Animation::load(vfs, 1).ok()))
    }
    fn new(skeleton: Arc<Flver2>, animation: Option<Animation>) -> Self {
        let bind = skeleton.compute_bind_pose_matrices();
        let slots = animation
            .as_ref()
            .map(|a| a.rig.palette_indices(&skeleton))
            .unwrap_or_default();
        Self {
            skeleton,
            bind,
            slots,
            animation,
        }
    }
}

#[derive(Debug)]
pub struct CachedPartAsset {
    pub name: String,
    pub mesh: Arc<Flver2>,
    skin: PartSkin,
    textures: HashMap<String, DdsImage>,
}

fn filename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn binder_textures(
    binder: &Bnd4Archive,
    common: Option<&VirtualFileSystem>,
) -> HashMap<String, DdsImage> {
    let mut textures = HashMap::new();
    for e in binder.entries() {
        let key = filename(
            e.virtual_path
                .as_deref()
                .or(e.name.as_deref())
                .unwrap_or_default(),
        )
        .to_ascii_lowercase();
        let Some(stem) = key.trim_end_matches(".dcx").strip_suffix(".tpf") else {
            continue;
        };
        let loose =
            common.and_then(|vfs| read(vfs, &format!("model/parts/common/{stem}.tpf")).ok());
        let Some(pkg) = loose
            .as_deref()
            .and_then(|b| TpfPackage::parse(b).ok())
            .or_else(|| TpfPackage::parse(&binder.entry_bytes(e.index).ok()?).ok())
        else {
            continue;
        };
        for image in pkg.entries {
            if let Some(name) = ds2_formats::flver::normalized_diffuse_stem(&image.name)
                && let Ok(dds) = image.parse_dds()
            {
                textures.insert(name, dds);
            }
        }
    }
    textures
}
pub(super) fn common_textures(vfs: &VirtualFileSystem) -> HashMap<String, DdsImage> {
    for path in [
        "model/parts/common.commonbnd.dcx",
        "model/parts/common.commonbnd",
    ] {
        if let Ok(bytes) = read(vfs, path)
            && let Ok(binder) = Bnd4Archive::parse(&bytes)
        {
            return binder_textures(&binder, Some(vfs));
        }
    }
    HashMap::new()
}
impl CachedPartAsset {
    fn load(
        vfs: &VirtualFileSystem,
        path: &str,
        animation: Option<&Animation>,
        character: bool,
    ) -> Result<Self> {
        let bytes = read(vfs, path)?;
        let bnd = Bnd4Archive::parse(&bytes)?;
        let exact = filename(path).replace(".bnd", ".flv");
        let mut candidates = Vec::new();
        for e in bnd.entries() {
            let name = filename(
                e.virtual_path
                    .as_deref()
                    .or(e.name.as_deref())
                    .unwrap_or_default(),
            )
            .to_ascii_lowercase();
            if (name.ends_with(".flv") || name.ends_with(".flver"))
                && !name.ends_with("_s.flv")
                && !name.ends_with("_s.flver")
            {
                candidates.push((name, e.index));
            }
        }
        candidates.sort_by_key(|(name, _)| name != &exact);
        let (name, mesh) = candidates
            .into_iter()
            .find_map(|(name, i)| {
                let mesh = Flver2::parse(&bnd.entry_bytes(i).ok()?).ok()?;
                (!mesh.bones.is_empty() && mesh.meshes.iter().any(|m| !m.vertices.is_empty()))
                    .then_some((name, mesh))
            })
            .context("no renderable FLVER")?;
        let tex = character
            .then(|| read(vfs, &path.replace(".bnd", ".texbnd")).ok())
            .flatten();
        let binder = tex
            .as_deref()
            .and_then(|b| Bnd4Archive::parse(b).ok())
            .unwrap_or(bnd);
        let textures = binder_textures(&binder, None);
        let skin = animation
            .map(|a| PartSkin::new(&mesh, &a.rig))
            .unwrap_or_default();
        Ok(Self {
            name,
            mesh: Arc::new(mesh),
            skin,
            textures,
        })
    }
}
#[derive(Debug)]
pub struct Attachment {
    pub part: Arc<CachedPartAsset>,
    socket: i16,
    grip: Mat4,
}

#[derive(Debug)]
pub struct NpcVisual {
    common: Arc<HashMap<String, DdsImage>>,
    pub part_display_masks: Vec<u64>,
    base: Arc<BaseRig>,
    pub parts: Vec<Arc<CachedPartAsset>>,
    pub items: Vec<Attachment>,
}

#[derive(Debug, Clone)]
pub struct LoadedFriendlyNpc {
    pub spec: NpcPlacementSpec,
    pub default_enabled: bool,
    pub visual: Arc<NpcVisual>,
}

fn outfit(vfs: &VirtualFileSystem, spec: &NpcVisualSpec) -> Vec<String> {
    let NpcVisualSpec::HumanoidParts {
        gender,
        face_type,
        face_id,
        head_armor_set,
        body_armor_set,
        arm_armor_set,
        leg_armor_set,
        hide_face,
        hide_hair,
        ..
    } = *spec
    else {
        return Vec::new();
    };
    let gender = if gender == 1 { 'f' } else { 'm' };
    let find = |dir, prefix, id| {
        let path = part_path_for_gender(vfs, dir, prefix, id, gender);
        if path.is_none() {
            warn!(prefix, id, "missing NPC part");
        }
        path
    };
    let mut paths = Vec::new();
    let helmet = head_armor_set.and_then(|id| find("head", "hd", id));
    let covered = helmet.is_some();
    paths.extend(helmet);
    for (dir, prefix, set) in [
        ("body", "bd", body_armor_set),
        ("arm", "am", arm_armor_set),
        ("leg", "lg", leg_armor_set),
    ] {
        paths.extend(
            set.and_then(|id| find(dir, prefix, id))
                .or_else(|| find(dir, prefix, 1001)),
        );
    }
    if face_type == 2 || (covered && hide_face) {
        return paths;
    }
    if face_type == 0
        && let Some(id) = face_id
        && let Some(path) = find("face", "fc", id.into())
    {
        paths.push(path);
    } else {
        paths.extend(find("face", "fg", 1001));
        paths.extend(find("face", "fg", 2001));
        if !covered || !hide_hair {
            paths.extend(find("face", "fg", if gender == 'f' { 7020 } else { 7001 }));
        }
    }
    paths
}

#[derive(Default)]
struct Cache {
    common: Option<Arc<HashMap<String, DdsImage>>>,
    humanoid: Option<Arc<BaseRig>>,
    parts: HashMap<String, Arc<CachedPartAsset>>,
    visuals: Vec<(NpcVisualSpec, Arc<NpcVisual>)>,
}

impl Cache {
    fn visual(
        &mut self,
        vfs: &VirtualFileSystem,
        player: Option<&LoadedPlayerAssets>,
        spec: &mut NpcVisualSpec,
    ) -> Result<Arc<NpcVisual>> {
        let mut hands = Vec::new();
        match spec {
            NpcVisualSpec::BespokeRig {
                model_id, anim_id, ..
            } => {
                if vfs.resolve_layer(&animation_path(*anim_id)).is_err() {
                    *anim_id = *model_id;
                }
            }
            NpcVisualSpec::HumanoidParts {
                right_weapon,
                left_weapon,
                ..
            } => {
                for (socket, hand) in [
                    (DUMMY_RIGHT_HAND_WEAPON, right_weapon),
                    (DUMMY_LEFT_HAND_WEAPON, left_weapon),
                ] {
                    let Some(w) = hand else { continue };
                    let path =
                        part_path_for_gender(vfs, "weapon", "wp", w.model_id, 'm').or_else(|| {
                            w.is_shield = true;
                            part_path_for_gender(vfs, "shield", "sd", w.model_id, 'm')
                        });
                    if let Some(path) = path {
                        hands.push((path, socket, w.is_shield));
                    } else {
                        warn!(model = w.model_id, "missing NPC hand equipment");
                        *hand = None;
                    }
                }
            }
        }
        if let Some((_, visual)) = self.visuals.iter().find(|(key, _)| key == spec) {
            return Ok(visual.clone());
        }
        let common = self
            .common
            .get_or_insert_with(|| {
                player
                    .map(|p| p.common_textures.clone())
                    .unwrap_or_else(|| Arc::new(common_textures(vfs)))
            })
            .clone();
        let visual = match *spec {
            NpcVisualSpec::BespokeRig {
                model_id,
                anim_id,
                base_display_mask,
            } => {
                let animation = Animation::load(vfs, anim_id)
                    .map_err(|error| warn!(%error,"using NPC bind pose"))
                    .ok();
                let path = format!("model/chr/c{model_id:04}.bnd");
                let part = CachedPartAsset::load(vfs, &path, animation.as_ref(), true)?;
                let base = Arc::new(BaseRig::new(part.mesh.clone(), animation));
                NpcVisual {
                    common,
                    part_display_masks: vec![base_display_mask],
                    base,
                    parts: vec![Arc::new(part)],
                    items: vec![],
                }
            }
            NpcVisualSpec::HumanoidParts {
                face_hair_display_mask,
                ..
            } => {
                if self.humanoid.is_none() {
                    self.humanoid = Some(Arc::new(BaseRig::humanoid(vfs, player)?));
                }
                let base = self.humanoid.clone().context("missing humanoid rig")?;
                let mut part = |path: String| -> Option<Arc<CachedPartAsset>> {
                    if let Some(p) = self.parts.get(&path) {
                        return Some(p.clone());
                    }
                    let p = Arc::new(
                        CachedPartAsset::load(vfs, &path, base.animation.as_ref(), false)
                            .map_err(|error| warn!(%error,%path,"invalid NPC part"))
                            .ok()?,
                    );
                    self.parts.insert(path, p.clone());
                    Some(p)
                };
                let mut part_display_masks = vec![];
                let mut has_helmet = false;
                let parts: Vec<_> = outfit(vfs, spec)
                    .into_iter()
                    .filter_map(|path| {
                        let face = path.starts_with("model/parts/face/");
                        let helmet = path.starts_with("model/parts/head/");
                        let loaded = part(path)?;
                        has_helmet |= helmet;
                        part_display_masks.push(if face && has_helmet {
                            face_hair_display_mask
                        } else {
                            u64::MAX
                        });
                        Some(loaded)
                    })
                    .collect();
                ensure!(!parts.is_empty(), "empty NPC outfit");
                let items = hands
                    .into_iter()
                    .filter_map(|(path, socket, shield)| {
                        let part = part(path)?;
                        let mut grip = gear::item_grip(&part.mesh);
                        if shield && socket == DUMMY_LEFT_HAND_WEAPON {
                            let hand = |id| base.skeleton.socket_world_matrix(id, &base.bind);
                            grip = mirrored_grip(
                                hand(DUMMY_RIGHT_HAND_WEAPON)?,
                                hand(DUMMY_LEFT_HAND_WEAPON)?,
                                grip,
                            );
                        }
                        base.skeleton.socket_world_matrix(socket, &base.bind)?;
                        Some(Attachment { part, socket, grip })
                    })
                    .collect();
                NpcVisual {
                    common,
                    part_display_masks,
                    base,
                    parts,
                    items,
                }
            }
        };
        let visual = Arc::new(visual);
        self.visuals.push((spec.clone(), visual.clone()));
        Ok(visual)
    }
}

pub(super) fn load(
    vfs: &VirtualFileSystem,
    map: &str,
    player: Option<&LoadedPlayerAssets>,
) -> Result<Vec<LoadedFriendlyNpc>> {
    let local = |name: &str| -> Result<_> {
        Ok(ParamFile::parse(&read(
            vfs,
            &format!("param/{name}_{map}.param"),
        )?)?)
    };
    let generators = local("generatorparam")?;
    let scripts = MapScripts::from_generator_tables(
        &local("generatorlocation")?,
        &generators,
        &local("eventparam")?,
    );
    if scripts.talk_generators().is_empty() {
        return Ok(Vec::new());
    }
    let mut regulation = None;
    let mut global = |name: &str| -> Result<_> {
        let path = format!("{name}.param");
        if let Ok(bytes) = vfs.read(&format!("param/{path}")) {
            return Ok(ParamFile::parse(&bytes)?);
        }
        if regulation.is_none() {
            let key = RegulationKeyConfig::from_env()?;
            regulation = Some(unwrap_regulation_ctr(&vfs.read_regulation()?, &key)?);
        }
        Ok(ParamFile::parse(
            &regulation
                .as_ref()
                .context("missing regulation")?
                .entry_bytes_by_path(&path)?,
        )?)
    };
    let skins = global("NpcPlayerSkinParam").ok();
    let specs = resolve_friendly_npc_specs(
        &scripts,
        &NpcTables {
            items: player.map(|a| &a.kit.consumables.items),
            generators: &generators,
            registrations: &local("generatorregistparam")?,
            enemy_culling: global("EnemyCullingParam").ok().as_ref(),
            enemies: &global("EnemyParam")?,
            status: &global("NpcPlayerStatusParam")?,
            armor: &global("ArmorParam")?,
            masks: &global("EquipInterfereParam")?,
            weapons: &global("WeaponParam")?,
        },
    );
    let mut cache = Cache::default();
    let world = Default::default();
    Ok(specs
        .into_iter()
        .filter_map(|mut spec| {
            let visual = cache
                .visual(vfs, player, &mut spec.visual)
                .map_err(|error| warn!(%error,generator=spec.generator_id,"skipping NPC"))
                .ok()?;
            spec.visual
                .resolve_skin_tint(skins.as_ref(), |offset| visual.skin_tint(offset));
            Some(LoadedFriendlyNpc {
                default_enabled: scripts.enabled(spec.generator_id, &world),
                spec,
                visual,
            })
        })
        .collect())
}

pub struct NpcPose {
    pub can_turn: bool,
    pub part_display_masks: Vec<u64>,
    pub palettes: Vec<Vec<Mat4>>,
    pub attached: Vec<Mat4>,
    pub animated: bool,
}

impl NpcVisual {
    pub fn textures(&self) -> HashMap<String, DdsImage> {
        let mut textures = HashMap::new();
        for part in self.parts.iter().chain(self.items.iter().map(|i| &i.part)) {
            textures.extend(part.textures.clone());
        }
        for (name, image) in self.common.iter() {
            textures
                .entry(name.clone())
                .or_insert_with(|| image.clone());
        }
        textures
    }
}

impl LoadedFriendlyNpc {
    pub fn startup(&self) -> Option<MorphemeRuntime> {
        let animation = self.visual.base.animation.as_ref()?;
        let mut graph = animation.graph.clone();
        animation.start(&mut graph, self.spec.start_up_state_type);
        Some(graph)
    }

    pub fn step(&self, runtime: Option<&mut MorphemeRuntime>, world: Mat4, dt: f32) -> NpcPose {
        let base = &self.visual.base;
        let mut part_display_masks = self.visual.part_display_masks.clone();
        let mut can_turn = false;
        let sampled = runtime.and_then(|rt| {
            let a = base.animation.as_ref()?;
            rt.step_npc(self.spec.start_up_state_type, dt);
            if rt
                .playback
                .as_ref()
                .is_none_or(|p| a.clips.get(p.selection.clip).is_none())
            {
                a.start(rt, self.spec.start_up_state_type);
            }
            let p = rt.playback.as_ref()?;
            if matches!(self.spec.visual, NpcVisualSpec::BespokeRig { .. })
                && let Some(events) = a.draw_tracks.get(&(p.selection.clip as i32))
            {
                part_display_masks[0] =
                    DrawMaskEvent::evaluate(part_display_masks[0], events, p.elapsed);
            }
            let clip = a.clips.get(p.selection.clip)?;
            let pose =
                a.rig
                    .sample_pose(a.channels.as_deref(), clip, p.elapsed, p.selection.looping);
            let bones = a.rig.world(&pose)?;
            can_turn = match self.spec.visual {
                NpcVisualSpec::BespokeRig { .. } => {
                    !rt.in_machine("SM_StartUp")
                        && (rt.in_machine("SM_BasicMove") || rt.in_machine("SM_Attack"))
                }
                NpcVisualSpec::HumanoidParts { .. } => {
                    // Standing thighs point down. A horizontal thigh indicates a seated or kneeling pose.
                    let joint = |name: &str| {
                        a.rig
                            .bone_names
                            .iter()
                            .position(|n| n == name)
                            .and_then(|i| bones.get(i))
                            .map(|b| b.w_axis.truncate())
                    };
                    [("L_Thigh", "L_Calf"), ("R_Thigh", "R_Calf")]
                        .iter()
                        .all(|(hip, knee)| {
                            joint(hip).zip(joint(knee)).is_some_and(|(h, k)| {
                                (h - k).normalize_or_zero().y > std::f32::consts::FRAC_1_SQRT_2
                            })
                        })
                }
            };
            let delta: Vec<_> = bones.iter().zip(&a.inverse).map(|(b, i)| *b * *i).collect();
            Some((bones, delta))
        });
        let palettes = self
            .visual
            .parts
            .iter()
            .map(|part| match &sampled {
                Some((_, delta)) => part.skin.palette(delta),
                None => vec![Mat4::IDENTITY; part.mesh.bones.len()],
            })
            .collect();
        let mut attached = Vec::new();
        if !self.visual.items.is_empty() {
            let mut transforms = base.bind.clone();
            if let Some((bones, delta)) = &sampled {
                for ((m, slot), bone) in transforms
                    .iter_mut()
                    .zip(&base.slots)
                    .zip(&base.skeleton.bones)
                {
                    if let Some(i) = *slot {
                        *m = match bone.name.as_str() {
                            "R_Weapon" | "L_Weapon" => bones[i],
                            _ => delta[i] * *m,
                        };
                    }
                }
            }
            for item in &self.visual.items {
                if let Some(socket) = base.skeleton.socket_world_matrix(item.socket, &transforms) {
                    attached.push(world * socket * item.grip);
                }
            }
        }
        NpcPose {
            can_turn,
            part_display_masks,
            palettes,
            attached,
            animated: sampled.is_some(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn table(name: &str, version: u16, rows: &[(u32, Vec<u8>)]) -> ParamFile {
        let rows: Vec<_> = rows
            .iter()
            .map(|(id, bytes)| (*id, None, bytes.as_slice()))
            .collect();
        ParamFile::parse(&ds2_formats::param::encode_param_table(
            name, version, true, false, &rows,
        ))
        .unwrap()
    }
    fn record(size: usize, fields: &[(usize, i32)]) -> Vec<u8> {
        let mut bytes = vec![0; size];
        for &(at, value) in fields {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
    fn fixture() -> (MapScripts, Vec<NpcPlacementSpec>) {
        let mut locations = Vec::new();
        let mut generators = Vec::new();
        let mut registrations = Vec::new();
        let mut events = Vec::new();
        let mut enemies = Vec::new();
        for i in 0..6 {
            let yaw = if i == 0 { 180f32 } else { 0. };
            locations.push((i, record(32, &[(16, yaw.to_bits() as i32)])));
            let mut generator = record(160, &[(8, i as i32 + 10)]);
            generator[13] = 1;
            if i == 0 {
                generator[29] = 7;
                generator[32] = 9;
            }
            generators.push((i, generator));
            let logic = if i == 4 { -1 } else { 1000 };
            registrations.push((
                i + 10,
                record(16, &[(0, i as i32 + 20), (4, logic), (8, -1)]),
            ));
            let mut event = record(16, &[(4, i as i32)]);
            event[10] = u8::from(i != 5);
            events.push((i, event));
            let (model, status, group) = match i {
                0 | 1 => (1, 100 + i as i32, 0),
                3 | 5 => (7999, -1, 1),
                _ => (7999, -1, 2),
            };
            enemies.push((
                i + 20,
                record(360, &[(0, model), (16, status), (20, group)]),
            ));
        }
        let generators = table("GENERATOR_PARAM", 16, &generators);
        let scripts = MapScripts::from_generator_tables(
            &table("GENERATOR_LOCATION_PARAM", 2, &locations),
            &generators,
            &table("EVENT_PARAM", 1, &events),
        );
        let mut male = record(212, &[(0x6c, 44), (0x78, 45), (0x84, 71), (0x88, 72)]);
        male[4..6].copy_from_slice(&500i16.to_le_bytes());
        let mut female = male.clone();
        female[0] = 1;
        female[3] = 1;
        female[4..6].fill(255);
        female[0x84..0x88].fill(255);
        let mut mask = vec![0; 72];
        mask[36..38].fill(1);
        mask[59..68].fill(1);
        let armor = |set| {
            record(
                ArmorParamRecord::sotfs_paramdef().row_byte_size(),
                &[(8, set), (16, 9)],
            )
        };
        let weapon = |model| {
            record(
                WeaponParamRecord::sotfs_paramdef().row_byte_size(),
                &[(4, model)],
            )
        };
        let specs = resolve_friendly_npc_specs(
            &scripts,
            &NpcTables {
                items: None,
                generators: &generators,
                registrations: &table("GENERATOR_REGIST_PARAM", 7, &registrations),
                enemy_culling: None,
                enemies: &table("CHR_PARAM", 51, &enemies),
                status: &table("NPC_PLAYER_STATUS_PARAM", 1, &[(100, male), (101, female)]),
                armor: &table("ARMOR_PARAM", 7, &[(71, armor(5678)), (72, armor(9999))]),
                masks: &table("EQUIP_INTERFERE_PARAM", 1, &[(9, mask)]),
                weapons: &table("WEAPON_PARAM", 24, &[(44, weapon(16)), (45, weapon(17))]),
            },
        );
        (scripts, specs)
    }
    #[test]
    fn status_rows_select_independent_skin_adjustments() {
        use ds2_formats::{DdsMipLevel, DdsPixelFormat, FlverMaterial, FlverTextureSlot};
        use ds2_render::pipeline::material_skin_tint;
        let (_, mut specs) = fixture();
        let skin_row = |rgb: [f32; 3]| {
            let mut bytes = vec![1, 0, 0, 0];
            bytes.extend(rgb.into_iter().flat_map(f32::to_le_bytes));
            bytes
        };
        let skins = table(
            "NPC_PLAYER_SKIN_PARAM",
            1,
            &[
                (100, skin_row([-0.25, 0., 0.125])),
                (101, skin_row([0., -0.125, 0.])),
                (102, vec![0; 8]),
            ],
        );
        assert_eq!(skin_offsets(&skins, 102), None);
        let shared = DdsImage {
            width: 1,
            height: 1,
            array_layers: 1,
            format: DdsPixelFormat::Rgba8Unorm { srgb: true },
            mips: vec![DdsMipLevel {
                level: 0,
                width: 1,
                height: 1,
                data: vec![128, 128, 128, 255],
            }],
        };
        let original = shared.clone();
        let material = |shader: &str, path: &str| FlverMaterial {
            name: String::new(),
            flags: 0,
            display_mask: None,
            mtd_path: shader.into(),
            textures: vec![FlverTextureSlot {
                slot_type: "g_DiffuseTexture".into(),
                path: path.into(),
                scale: glam::Vec2::ONE,
            }],
        };
        let skin = material(r"custom\Human[Skin][AO].mtd", "shared_d.dds");
        let armor = material("P[Cloth].mtd", "shared_d.dds");
        let baked = material("Human[Skin].mtd", "FC_custom_d.dds");
        for spec in &mut specs[..2] {
            spec.visual.resolve_skin_tint(Some(&skins), |offset| {
                let base = diffuse_median(&shared, std::iter::once(glam::Vec2::ZERO))?;
                Some(linear_tint(base, offset, None))
            });
            let tint = spec.visual.skin_tint();
            assert_eq!(material_skin_tint(&skin, tint), tint);
            assert_eq!(material_skin_tint(&armor, tint), [1.; 3]);
            assert_eq!(material_skin_tint(&baked, tint), [1.; 3]);
        }
        let [a, b] = [0, 1].map(|i| specs[i].visual.skin_tint());
        assert!(a[0] < 0.3 && a[1] == 1. && a[2] > 1.);
        assert!(b[0] == 1. && b[1] < 0.6 && b[2] == 1.);
        assert_eq!(specs[2].visual.skin_tint(), [1.; 3]);
        assert_eq!(shared, original);
    }

    #[test]
    fn talk_owners_resolve_equipment_and_shared_gates() {
        let (scripts, specs) = fixture();
        assert_eq!(
            specs.iter().map(|s| s.generator_id).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(
            specs[0].visual,
            NpcVisualSpec::HumanoidParts {
                npc_status_id: 100,
                skin_tint: [1.; 3],
                gender: 0,
                face_type: 0,
                face_id: Some(500),
                head_armor_set: Some(5678),
                body_armor_set: Some(9999),
                arm_armor_set: None,
                leg_armor_set: None,
                face_hair_display_mask: !((3 << 28) | (511 << 51)),
                hide_face: true,
                hide_hair: true,
                right_weapon: Some(NpcHandEquipSpec {
                    weapon_id: 44,
                    model_id: 16,
                    is_shield: false
                }),
                left_weapon: Some(NpcHandEquipSpec {
                    weapon_id: 45,
                    model_id: 17,
                    is_shield: false
                }),
            }
        );
        assert!(matches!(
            specs[1].visual,
            NpcVisualSpec::HumanoidParts {
                gender: 1,
                face_type: 1,
                face_id: None,
                hide_face: false,
                hide_hair: false,
                ..
            }
        ));
        assert_eq!(
            specs[2].visual,
            NpcVisualSpec::BespokeRig {
                model_id: 7999,
                anim_id: 7999,
                base_display_mask: 1
            }
        );
        let mut ez = ds2_core::ezstate::EzStateRuntime::new(&scripts);
        assert!(ez.is_generator_enabled(0));
        ez.world.flags.write(9, 1);
        assert!(!ez.is_generator_enabled(0));
        assert!(ez.is_generator_enabled(1));
        for (spec, expected) in specs.iter().zip([Vec3::NEG_Z, Vec3::Z]) {
            assert!(
                spec.world_matrix(&CollisionWorld::new())
                    .transform_vector3(Vec3::NEG_Z)
                    .abs_diff_eq(expected, 1e-5)
            );
        }
    }
    #[test]
    fn only_standing_roots_follow_near_walkable_terrain() {
        let (_, mut specs) = fixture();
        let spec = &mut specs[0];
        let mut world = CollisionWorld::new();
        world
            .add_static_trimesh(
                &[
                    Vec3::new(-1., 0., -1.),
                    Vec3::new(0., 0., 1.),
                    Vec3::new(1., 0., -1.),
                ],
                &[[0, 1, 2]],
            )
            .unwrap();
        world.step();
        for (height, link, startup, expected) in [
            (0.2, 0, 1, 0.),
            (0.2, 9, 0, 0.2),
            (0.2, 0, 2, 0.2),
            (0.4, 0, 0, 0.4),
            (-50., 0, 0, -50.),
        ] {
            spec.location.position.y = height;
            spec.location.inherit_instance_id = link;
            spec.start_up_state_type = startup;
            assert!((spec.world_matrix(&world).w_axis.y - expected).abs() < 1e-5);
        }
    }

    #[test]
    fn prop_visibility_is_limited_to_authored_window() {
        use ds2_formats::timeact::{TimeActArg, TimeActEvent};
        let events = [[21, 1], [22, 0], [64, 1]]
            .into_iter()
            .filter_map(|args| {
                DrawMaskEvent::parse(&TimeActEvent {
                    kind: 2501,
                    start: 0.25,
                    end: 0.75,
                    args: TimeActArg(&args),
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(DrawMaskEvent::evaluate(1, &[], 0.), 1);
        for (t, expected) in [
            (0., 1),
            (0.25, 1 | (1 << 21)),
            (0.75, 1 | (1 << 21)),
            (1., 1),
        ] {
            assert_eq!(DrawMaskEvent::evaluate(1, &events, t), expected);
        }
        assert_eq!(
            DrawMaskEvent::evaluate(1 | (1 << 22), &events, 0.5),
            1 | (1 << 21)
        );
    }
    #[test]
    fn open_hat_keeps_sculpted_face() {
        let (_, mut specs) = fixture();
        let mut source = ds2_vfs::MemorySource::new("hat");
        let paths = [
            "model/parts/head/hd_5678_m.bnd",
            "model/parts/face/fc_0500_m.bnd",
        ];
        for path in paths {
            source.insert(path, vec![0]).unwrap();
        }
        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, source);
        let spec = &mut specs[0].visual;
        assert_eq!(outfit(&vfs, spec), paths[..1]);
        let mut row = [0; 72];
        for g in [51, 55, 57] {
            row[8 + g] = 1;
        }
        if let NpcVisualSpec::HumanoidParts {
            hide_face,
            hide_hair,
            ..
        } = spec
        {
            (*hide_face, *hide_hair) = gear::helmet_mask(&row);
        }
        assert_eq!(outfit(&vfs, spec), paths);
    }
    #[test]
    fn absent_custom_armor_and_face_use_available_cuts() {
        let (_, mut specs) = fixture();
        let mut source = ds2_vfs::MemorySource::new("parts");
        let paths = [
            "model/parts/body/bd_1001_m.bnd",
            "model/parts/face/fg_1001_m.bnd",
        ];
        for path in paths {
            source.insert(path, vec![0]).unwrap();
        }
        let mut vfs = VirtualFileSystem::new();
        vfs.mount(0, source);
        if let NpcVisualSpec::HumanoidParts { face_id, .. } = &mut specs[0].visual {
            *face_id = Some(9999);
        }
        for spec in &specs[..2] {
            assert_eq!(outfit(&vfs, &spec.visual), paths);
        }
    }
}
