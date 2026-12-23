use super::*;
use ds2_core::equipment::{Gear, HudLayout, InventoryCatalog, PlayerLoadout};
use ds2_formats::{Bnd4Archive, DdsImage, TpfPackage};
use ds2_render::pipeline::Hud;
use ds2_vfs::VfsPath;

type Color = [f32; 4];
const GOLD: Color = [0.85, 0.57, 0.24, 1.];
const INK: Color = [0.017, 0.015, 0.013, 0.94];
const PAPER: Color = [0.86, 0.81, 0.68, 1.];
const BLUE: Color = [0.27, 0.66, 1., 1.];
const RED: Color = [1., 0.22, 0.14, 1.];
const LABELS: [&str; 14] = [
    "R1", "R2", "R3", "L1", "L2", "L3", "HEAD", "CHEST", "HANDS", "LEGS", "RING 1", "RING 2",
    "RING 3", "RING 4",
];
struct Canvas<'a> {
    layout: HudLayout,
    hud: &'a mut Hud,
    gpu: &'a mut GpuScene,
    renderer: &'a Renderer,
    vfs: &'a VirtualFileSystem,
}
fn tpf(b: &[u8]) -> Option<DdsImage> {
    TpfPackage::parse(b).ok()?.entries.first()?.parse_dds().ok()
}
fn texture(v: &VirtualFileSystem, id: u32) -> Option<DdsImage> {
    if id <= 3 {
        let name = ["", "fe_hpgage_01.tpf", "l_keymenu.tpf", "soul_gauge.tpf"][id as usize];
        let data = v
            .read_decompressed(&VfsPath::parse("menu/01.febnd.dcx").ok()?)
            .ok()?;
        return tpf(&Bnd4Archive::parse(&data)
            .ok()?
            .entry_bytes_by_path(name)
            .ok()?);
    }
    let icon = |key: u32| tpf(&v.read(&format!("menu/tex/icon/ic_{key:010}.tpf")).ok()?);
    icon(id).or_else(|| {
        if id >= 40_000_000 {
            icon(id / 10 * 10)
        } else {
            None
        }
    })
}
impl Canvas<'_> {
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        self.hud.bar(self.layout.rect(x, y, w, h), 1., c);
    }
    fn text(&mut self, x: f32, y: f32, size: f32, s: &str, c: Color) {
        let l = self.layout;
        self.hud.text(
            [x / l.width, y / l.height],
            [size / l.width, size / l.height],
            s,
            c,
        );
    }
    fn image(&mut self, id: u32, xywh: [f32; 4], uv: [f32; 4]) {
        if self
            .gpu
            .cache_hud_image(self.renderer, id, || texture(self.vfs, id))
        {
            let [x, y, w, h] = xywh;
            self.hud.image(id, self.layout.rect(x, y, w, h), uv);
        }
    }
    fn cell(&mut self, x: f32, y: f32, size: f32, id: Option<u32>, selected: bool) {
        self.rect(
            x,
            y,
            size,
            size,
            if selected {
                GOLD
            } else {
                [0.23, 0.18, 0.11, 0.94]
            },
        );
        self.rect(
            x + 2.,
            y + 2.,
            size - 4.,
            size - 4.,
            if selected {
                [0.20, 0.085, 0.02, 1.]
            } else {
                INK
            },
        );
        if let Some(id) = id {
            if self
                .gpu
                .cache_hud_image(self.renderer, id, || texture(self.vfs, id))
            {
                self.hud.image(
                    id,
                    self.layout.rect(x + 4., y + 2., size - 8., size - 4.),
                    [0., 0., 1., 1.],
                );
            } else {
                self.text(x + 6., y + size / 2. - 5., 1.2, &id.to_string(), GOLD);
            }
        }
    }
    fn field(&mut self, x: f32, y: f32, title: &str, a: f32, b: f32, lower: bool) {
        self.text(x, y, 2., title, PAPER);
        self.text(x + 186., y, 2., &format!("{a:>6.1} >"), PAPER);
        self.text(
            x + 304.,
            y,
            2.,
            &format!("{b:>6.1}"),
            if a == b {
                PAPER
            } else if ds2_core::equipment::stat_delta(a, b, lower) > 0. {
                BLUE
            } else {
                RED
            },
        );
    }
    fn menu(&mut self, m: &EquipmentMenuState, l: &PlayerLoadout, c: &InventoryCatalog) {
        let x = (self.layout.width - 1216.) / 2.;
        let y = (self.layout.height - 642.) / 2.;
        self.rect(x, y, 1216., 642., INK);
        self.rect(x, y, 1216., 2., GOLD);
        self.text(x + 24., y + 22., 3., "Equipment", GOLD);
        self.rect(x + 702., y + 18., 1., 585., GOLD);
        for (i, label) in LABELS.iter().enumerate() {
            let u = x + 24. + (i % 7) as f32 * 94.;
            let v = y + 62. + (i / 7) as f32 * 104.;
            self.cell(u, v, 78., l.equipped(i).map(Gear::id), i == m.slot);
            let active = i < 6 && l.active_slot(i >= 3) == i % 3;
            self.text(
                u + 3.,
                v + 82.,
                1.7,
                label,
                if active { GOLD } else { PAPER },
            );
        }
        let items = c.items(m.slot);
        let picking = m.mode == MenuMode::ItemPicker;
        let current = l.equipped(m.slot);
        let candidate = if picking {
            let start = m.cursor / PAGE * PAGE;
            self.text(
                x + 260.,
                y + 27.,
                2.,
                &format!("Inventory  {} / {}", m.cursor + 1, items.len()),
                PAPER,
            );
            for (i, item) in items.iter().skip(start).take(PAGE).enumerate() {
                self.cell(
                    x + 26. + (i % 6) as f32 * 110.,
                    y + 278. + (i / 6) as f32 * 82.,
                    76.,
                    Some(item.gear.id()),
                    start + i == m.cursor,
                );
            }
            items.get(m.cursor)
        } else {
            self.text(
                x + 26.,
                y + 317.,
                2.,
                "Choose a slot to browse compatible gear",
                PAPER,
            );
            self.text(x + 26., y + 355., 2., "Gold labels mark active hands", GOLD);
            current.and_then(|g| c.get(g))
        };
        self.text(x+22.,y+614.,1.8,"WASD / D-pad   Enter / A select   X remove   Q E / LB RB page   Esc / B back   Tab / Start close",GOLD);
        let u = x + 727.;
        let Some(item) = candidate else {
            self.text(u, y + 26., 2., "Empty", GOLD);
            return;
        };
        let gear = item.gear;
        let after = l.preview(m.slot, Some(gear));
        let (d, a) = l.defense_and_load();
        let (e, b) = after.defense_and_load();
        let (str_req, dex) = gear.requirements();
        let cat = match gear {
            Gear::Hand(w) if w.class == ds2_core::equipment::WeaponClass::Shield => "Shield",
            Gear::Hand(_) => "Weapon",
            Gear::Armor(_) => LABELS[m.slot],
            Gear::Ring(_) => "Ring",
        };
        self.text(
            u,
            y + 24.,
            2.,
            &item.name.chars().take(38).collect::<String>(),
            GOLD,
        );
        self.text(u, y + 58., 2., cat, PAPER);
        self.text(
            u + 108.,
            y + 58.,
            2.,
            &format!("STR {str_req}  DEX {dex}"),
            if str_req > l.attrs.strength || dex > l.attrs.dexterity {
                RED
            } else {
                BLUE
            },
        );
        let (hp, stamina) = l.maxima(encounter::PLAYER_HP, 100.);
        let (new_hp, new_stamina) = after.maxima(encounter::PLAYER_HP, 100.);
        let rate =
            ds2_core::physics::PLAYER_REGEN_BASE / ds2_core::stats::BASE_STAMINA_REGEN_PER_SEC;
        for (i, (title, old, new, lower)) in [
            (
                "Weight",
                current.map_or(0., Gear::weight),
                gear.weight(),
                true,
            ),
            ("Load", a.equipped_weight, b.equipped_weight, true),
            ("Capacity", a.max_equip_load, b.max_equip_load, false),
            ("Load %", a.load_percent, b.load_percent, true),
            (
                "Right AR",
                l.hand_ar(false) as f32,
                after.hand_ar(false) as f32,
                false,
            ),
            (
                "Left AR",
                l.hand_ar(true) as f32,
                after.hand_ar(true) as f32,
                false,
            ),
            ("Poise", d.max_poise, e.max_poise, false),
            ("Max HP", hp as f32, new_hp as f32, false),
            ("Max stamina", stamina, new_stamina, false),
            (
                "Recovery/s",
                a.stamina_regen_per_sec * rate,
                b.stamina_regen_per_sec * rate,
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            self.field(u, y + 96. + 26. * i as f32, title, old, new, lower);
        }
        self.text(
            u,
            y + 357.,
            1.8,
            &format!("Roll  {:?} > {:?}", a.roll_tier, b.roll_tier),
            if a.roll_tier == b.roll_tier {
                PAPER
            } else if a.load_percent > b.load_percent {
                BLUE
            } else {
                RED
            },
        );
        self.rect(u, y + 388., 453., 1., GOLD);
        let mut line = String::new();
        let mut top = y + 404.;
        for word in item.description.split_whitespace() {
            if line.chars().count() + word.chars().count() > 45 {
                self.text(u, top, 1.65, &line, PAPER);
                line.clear();
                top += 17.;
                if top > y + 586. {
                    return;
                }
            }
            line.extend(word.chars().take(45));
            line.push(' ');
        }
        self.text(u, top, 1.65, &line, PAPER);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    renderer: &Renderer,
    gpu: &mut GpuScene,
    hud: &mut Hud,
    vfs: &VirtualFileSystem,
    assets: &LoadedPlayerAssets,
    m: &EquipmentMenuState,
    p: &PlayerCharacterController,
    enc: &Encounter,
    debug: bool,
) {
    let (w, h) = renderer.surface_size().unwrap_or((1280, 720));
    let layout = HudLayout::new(w, h);
    let mut ui = Canvas {
        layout,
        hud,
        gpu,
        renderer,
        vfs,
    };
    let l = &assets.kit.loadout;
    let catalog = &assets.kit.catalog;
    if m.captures() {
        ui.menu(m, l, catalog);
        return;
    }
    let (w, h) = (layout.width, layout.height);
    ui.rect(62., 34., 344., 36., INK);
    ui.rect(
        65.,
        37.,
        338. * (enc.player.hp as f32 / enc.max_hp as f32).clamp(0., 1.),
        14.,
        [0.51, 0.022, 0.018, 1.],
    );
    ui.rect(
        65.,
        55.,
        338. * (p.stamina.abs() / p.max_stamina.max(1.)).min(1.),
        10.,
        if p.stamina < 0. {
            RED
        } else if p.exhausted || p.stamina_delay_frames > 0 {
            GOLD
        } else {
            [0.11, 0.46, 0.13, 1.]
        },
    );
    ui.image(1, [14., 17., 82., 68.], [0., 0., 120. / 256., 88. / 128.]);
    for (dx, dy, id) in [
        (0., -1., l.spell),
        (-1., 0., l.left[0].map(|w| w.id)),
        (1., 0., l.right[0].map(|w| w.id)),
        (0., 1., l.quick_item),
    ] {
        let x = 99. + dx * 72.;
        let y = h - 183. + dy * 72.;
        ui.image(
            2,
            [x - 4., y - 5., 76., 78.],
            [0., 0., 80. / 256., 104. / 128.],
        );
        ui.cell(x, y, 68., id, false);
    }
    if let Some(item) = l.primary().and_then(|v| catalog.get(Gear::Hand(v))) {
        ui.text(30., h - 32., 2., &item.name, GOLD);
    }
    ui.rect(w - 250., h - 72., 217., 42., INK);
    ui.image(
        3,
        [w - 246., h - 69., 32., 36.],
        [0., 0., 26. / 64., 36. / 64.],
    );
    ui.text(w - 198., h - 58., 2., "Souls       0", PAPER);
    if debug {
        ui.rect(
            65.,
            72.,
            338. * (enc.player.poise / enc.player.defense.max_poise.max(0.01)).clamp(0., 1.),
            4.,
            GOLD,
        );
        ui.rect(
            65.,
            80.,
            338. * (p.equip_load.load_percent / 100.).clamp(0., 1.),
            4.,
            if p.equip_load.load_percent >= 70. {
                RED
            } else {
                BLUE
            },
        );
        let clip = assets
            .clips
            .get(
                assets
                    .resolved_clips
                    .attacks
                    .get(&p.attack_kind)
                    .map_or("", String::as_str),
            )
            .and_then(|c| c.clip_id);
        ui.text(
            34.,
            94.,
            1.7,
            &format!(
                "Regen {:.2}/s   Load {:.1}%   Attack clip {:?}",
                p.recovery_rate(enc.blocking),
                p.equip_load.load_percent,
                clip
            ),
            PAPER,
        );
        for (i, e) in enc.enemies.iter().enumerate() {
            let y = 34. + i as f32 * 48.;
            ui.rect(w - 340., y + 17., 286., 11., INK);
            ui.rect(
                w - 340.,
                y + 17.,
                286. * (e.fighter.hp as f32 / encounter::ENEMY_HP as f32).clamp(0., 1.),
                7.,
                RED,
            );
            ui.rect(
                w - 340.,
                y + 25.,
                286. * (e.fighter.poise / e.fighter.defense.max_poise.max(0.01)).clamp(0., 1.),
                3.,
                GOLD,
            );
            ui.text(
                w - 340.,
                y,
                1.7,
                &format!(
                    "{}   HP {}   Poise {:.1}",
                    e.id, e.fighter.hp, e.fighter.poise
                ),
                GOLD,
            );
        }
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation key"]
fn retail_hud_and_picker_render_offscreen() {
    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(ds2_vfs::resolve_game_dir_from_env().unwrap())
        .unwrap();
    let assets = crate::load_player_assets(&vfs).unwrap();
    let renderer = Renderer::new_headless(true).unwrap();
    let mut gpu = GpuScene::upload(
        &renderer,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        &Default::default(),
        &[],
    )
    .unwrap();
    let p =
        PlayerCharacterController::new(Vec3::ZERO, 100., assets.kit.loadout.defense_and_load().1);
    let enc = Encounter::default();
    for id in [1, 2, 3, 1000000, 21100100, 40030000] {
        assert!(gpu.cache_hud_image(&renderer, id, || texture(&vfs, id)));
        assert!(gpu.cache_hud_image(&renderer, id, || panic!("cached icon decoded twice")));
    }
    for mode in [MenuMode::Closed, MenuMode::SlotSelect, MenuMode::ItemPicker] {
        let mut hud = Hud::default();
        draw(
            &renderer,
            &mut gpu,
            &mut hud,
            &vfs,
            &assets,
            &EquipmentMenuState {
                mode,
                ..Default::default()
            },
            &p,
            &enc,
            true,
        );
        gpu.set_hud(&renderer, &hud);
        crate::render_headless_frame(
            &renderer,
            &gpu,
            &FreeCamera::majula_spawn().uniform(16. / 9.),
            1280,
            720,
        );
    }
}
