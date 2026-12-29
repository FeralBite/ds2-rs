use super::*;
use glam::Vec3;

/// Immutable skeleton resources shared by all c1000 instances.
#[derive(Debug, Clone)]
pub struct EnemyAssets {
    pub graph: ds2_core::morpheme_runtime::MorphemeRuntime,
    pub routes: HashMap<i32, ds2_core::morpheme_runtime::MotionRoute>,
    pub timelines: ds2_core::timeact::Timelines,
    pub mesh: Flver2,
    pub textures: HashMap<String, DdsImage>,
    pub run: NsaAnimationClip,
    pub walk: NsaAnimationClip,
    pub attack: NsaAnimationClip,
    hand: usize,
    pub idle: NsaAnimationClip,
    pub stagger: NsaAnimationClip,
    pub parried: NsaAnimationClip,
    pub stunned: NsaAnimationClip,
    pub backstab: NsaAnimationClip,
    pub riposte: NsaAnimationClip,
    pub guard_riposte: NsaAnimationClip,
    pub face_up: NsaAnimationClip,
    pub face_down: NsaAnimationClip,
    pub death: NsaAnimationClip,
    rig: MorphemeRig,
    skin: PartSkin,
    inverse: Vec<Mat4>,
    channels: Vec<u16>,
    chest: (usize, Vec3),
}
impl EnemyAssets {
    pub fn load(vfs: &VirtualFileSystem) -> anyhow::Result<Self> {
        let read = |path: &str| vfs.read_decompressed(&VfsPath::parse(path)?);
        let model = read("model/chr/c1000.bnd")?;
        let mesh = Flver2::parse(&Bnd4Archive::parse(&model)?.entry_bytes_by_path("c1000.flv")?)?;
        let tex = read("model/chr/c1000.texbnd")?;
        let binder = Bnd4Archive::parse(&tex)?;
        let mut textures = HashMap::new();
        for stem in mesh
            .materials
            .iter()
            .filter_map(|m| m.diffuse_texture_stem())
        {
            if textures.contains_key(&stem) {
                continue;
            }
            let package = TpfPackage::parse(&binder.entry_bytes_by_path(&format!("{stem}.tpf"))?)?;
            let image = package
                .entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(&stem))
                .context("missing c1000 diffuse")?;
            textures.insert(stem, image.parse_dds()?);
        }
        let animations = read("morpheme4/chr/c1000.anibnd.dcx")?;
        let binder = Bnd4Archive::parse(&animations)?;
        let raw = binder.entry_bytes_by_path("c1000.nmb")?;
        let bundle = MorphemeBundle::parse_simple_bundle(&raw)?;
        let network = ds2_formats::morpheme_network::MorphemeNetwork::parse(&bundle, &raw)?;
        let graph = ds2_core::morpheme_runtime::MorphemeRuntime::new(network);
        let mut routes = HashMap::new();
        let timelines = load_timelines(vfs, "timeact/chr/c100000_pl.tae", &bundle, &raw, &binder);
        let channels = full_channel_map(&bundle)
            .context("missing c1000 channel map")?
            .to_vec();
        let rig = bundle
            .rigs
            .into_iter()
            .next()
            .context("missing c1000 rig")?;
        let inverse = rig.inverse_bind().context("invalid c1000 bind pose")?;
        let skin = PartSkin::new(&mesh, &rig);
        let index = mesh
            .bones
            .iter()
            .position(|b| b.matches_name("Spine1"))
            .context("missing c1000 Spine1")?;
        let chest = (
            index,
            mesh.compute_bind_pose_matrices()[index].w_axis.truncate(),
        );
        let mut clip = |role: &str| -> anyhow::Result<_> {
            let mut matches = graph
                .network
                .clips
                .iter()
                .filter(|(_, name)| name.contains(role));
            let (&key, source) = matches
                .next()
                .with_context(|| format!("missing motion {role}"))?;
            anyhow::ensure!(matches.next().is_none(), "ambiguous motion {role}");
            let id = i32::try_from(key)?;
            let route = graph
                .motion_route(key)
                .with_context(|| format!("missing state for {role}"))?;
            routes.insert(id, route);
            let entry = binder.find_entry_by_id(id).context("missing c1000 clip")?;
            let name = entry
                .name
                .as_deref()
                .filter(|n| n.ends_with(source))
                .with_context(|| format!("expected c1000 {role} at {id}"))?;
            let clip = NsaAnimationClip::parse(name, &binder.entry_bytes(entry.index)?)?;
            anyhow::ensure!(
                clip.rig_bone_count as usize == channels.len(),
                "invalid c1000 channels for {role}"
            );
            Ok(clip.with_clip_id(id))
        };
        Ok(Self {
            timelines,
            run: clip("0010_Jog_")?,
            walk: clip("0010_Walk_")?,
            attack: clip("Attack_10_")?,
            hand: rig
                .bone_names
                .iter()
                .position(|n| n == "R_Hand")
                .context("missing c1000 hand")?,
            idle: clip("0000_Idle")?,
            stagger: clip("DmgStagger_B")?,
            parried: clip("DmgParryBreak_Sta")?,
            stunned: clip("DmgParryBreak_Loo")?,
            backstab: clip("CatchBackStabSlas")?,
            riposte: clip("CatchParryBreakSl")?,
            guard_riposte: clip("CatchGuardBreakSl")?,
            face_up: clip("DmgDownFaceUpEnd")?,
            face_down: clip("DmgDownFaceDownEn")?,
            death: clip("DieNormalSlash_F")?,
            routes,
            graph,
            mesh,
            textures,
            rig,
            inverse,
            skin,
            channels,
            chest,
        })
    }
    pub fn recovery(&self, kind: ds2_core::defense::CriticalKind) -> &NsaAnimationClip {
        match kind {
            ds2_core::defense::CriticalKind::Backstab => &self.face_down,
            ds2_core::defense::CriticalKind::Riposte => &self.face_up,
        }
    }
    pub fn sample(&self, clip: &NsaAnimationClip, time: f32, looping: bool) -> Vec<LocalPose> {
        self.rig
            .sample_pose(Some(&self.channels), clip, time, looping)
    }
    pub fn hand(&self, pose: &[LocalPose]) -> Vec3 {
        self.rig.world(pose).expect("validated c1000 rig")[self.hand]
            .w_axis
            .truncate()
    }
    pub fn skin_pose(&self, pose: &[LocalPose]) -> (Vec<Mat4>, Vec3) {
        let deltas = self
            .rig
            .deltas(pose, &self.inverse)
            .expect("validated c1000 rig");
        let palette = self.skin.palette(&deltas);
        let chest = palette[self.chest.0].transform_point3(self.chest.1);
        (palette, chest)
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn retail_enemy_routes() {
    let v = VirtualFileSystem::from_env(None).unwrap();
    let a = EnemyAssets::load(&v).unwrap();
    let mut graph = a.graph.clone();
    for clip in [
        &a.idle,
        &a.walk,
        &a.run,
        &a.attack,
        &a.stagger,
        &a.parried,
        &a.stunned,
        &a.backstab,
        &a.riposte,
        &a.guard_riposte,
        &a.face_up,
        &a.face_down,
        &a.death,
    ] {
        let id = clip.clip_id.unwrap();
        let route = &a.routes[&id];
        let p = graph.play_motion(route, 0.1).unwrap();
        assert_eq!(p.selection.clip, id as u32);
        let pose = a.sample(clip, p.elapsed, p.selection.looping);
        assert_eq!(pose.len(), a.rig.bone_names.len());
        let (palette, chest) = a.skin_pose(&pose);
        assert_eq!(palette.len(), a.mesh.bones.len());
        assert!(chest.is_finite() && palette.iter().all(|m| m.is_finite()));
    }
    assert!(!a.timelines[&a.attack.clip_id.unwrap()].hits.is_empty());
}
