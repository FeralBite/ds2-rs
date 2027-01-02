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
const ATTRIBUTES: [&str; 9] = [
    "VGR", "END", "VIT", "ATN", "STR", "DEX", "ADP", "INT", "FTH",
];
const LABELS: [&str; 24] = [
    "R1", "R2", "R3", "L1", "L2", "L3", "HEAD", "CHEST", "HANDS", "LEGS", "RING 1", "RING 2",
    "RING 3", "RING 4", "BELT 1", "BELT 2", "BELT 3", "BELT 4", "BELT 5", "BELT 6", "BELT 7",
    "BELT 8", "BELT 9", "BELT 10",
];
struct Canvas<'a> {
    catalog: &'a InventoryCatalog,
    character: &'a CharacterState,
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
    if id <= 4 {
        let name = [
            "",
            "fe_hpgage_01.tpf",
            "l_keymenu.tpf",
            "soul_gauge.tpf",
            "in-game_01.tpf",
        ][id as usize];
        let data = v
            .read_decompressed(
                &VfsPath::parse(if id == 4 {
                    "menu/40.febnd.dcx"
                } else {
                    "menu/01.febnd.dcx"
                })
                .ok()?,
            )
            .ok()?;
        return tpf(&Bnd4Archive::parse(&data)
            .ok()?
            .entry_bytes_by_path(name)
            .ok()?);
    }
    let icon = |key: u32| tpf(&v.read(&format!("menu/tex/icon/ic_{key:010}.tpf")).ok()?);
    icon(id)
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
    fn sprite(&mut self, id: u32, [x, y, w, h]: [f32; 4], src: [f32; 4]) {
        let dims = match id {
            1 | 2 => [256., 128.],
            3 => [64., 64.],
            _ => [1024., 1024.],
        };
        if self
            .gpu
            .cache_hud_image(self.renderer, id, || texture(self.vfs, id))
        {
            self.hud.sprite(id, self.layout.rect(x, y, w, h), dims, src);
        }
    }
    fn gear_cell(&mut self, x: f32, y: f32, size: f32, gear: Option<Gear>, selected: bool) {
        self.cell(x, y, size, gear.map(|g| (g.icon_id(), g.id())), selected);
        if let Some(Gear::Belt(b)) = gear {
            let count = self.character.bag().display_count(b.id).to_string();
            let width = count.len() as f32 * 9. + 5.;
            self.rect(x + size - width, y + size - 15., width, 15., INK);
            self.text(x + size - width + 3., y + size - 13., 1.5, &count, PAPER);
        }
    }
    fn cell(&mut self, x: f32, y: f32, size: f32, id: Option<(u32, u32)>, selected: bool) {
        self.sprite(2, [x, y, size, size], [81., 4., 75., 94.]);
        self.sprite(2, [x, y, size, size], [1., 0., 79., 104.]);
        if selected {
            self.sprite(
                2,
                [x - 5., y - 5., size + 10., size + 10.],
                [159., 4., 95., 120.],
            );
        }
        if let Some((icon, item)) = id {
            let icon = self.catalog.1.get(&item).map_or(icon, |i| i.gear.icon_id());
            if let Some(id) = [icon, item].into_iter().find(|&id| {
                id > 4
                    && self
                        .gpu
                        .cache_hud_image(self.renderer, id, || texture(self.vfs, id))
            }) {
                self.hud.image(
                    id,
                    self.layout.rect(x + 4., y + 2., size - 8., size - 4.),
                    [0., 0., 1., 1.],
                );
            } else {
                self.text(x + 6., y + size / 2. - 5., 1.2, &item.to_string(), GOLD);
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
    fn effect_lines(
        &mut self,
        x: f32,
        y: f32,
        l: &PlayerLoadout,
        c: &InventoryCatalog,
        enc: &Encounter,
    ) {
        let belt = l.active_belt_item().map_or_else(
            || "Empty".to_owned(),
            |b| {
                let name = c.1.get(&b.id).map_or("?", |i| i.name.as_str());
                format!("{name:.24} x{}", self.character.bag().display_count(b.id))
            },
        );
        self.text(x, y, 1.5, &format!("Belt {belt}"), GOLD);
        let stage = enc
            .item_use
            .route()
            .and_then(|r| r.graph.playback.as_ref())
            .map_or_else(
                || "Idle".to_owned(),
                |p| {
                    format!(
                        "Stage {}  {:.2}s  x{:.2}",
                        p.selection.clip, p.elapsed, p.speed
                    )
                },
            );
        self.text(x, y + 19., 1.5, &stage, PAPER);
        self.text(
            x,
            y + 38.,
            1.5,
            &format!("SpEffects {}", enc.sp_effects.active.len()),
            GOLD,
        );
        for (i, e) in enc.sp_effects.active.iter().enumerate() {
            self.text(
                x,
                y + 19. * (3 + i) as f32,
                1.5,
                &format!(
                    "{} R{} {:.1}s +{:.1} HP/s",
                    e.effect_id,
                    e.target_region,
                    e.remaining_sec,
                    e.healing_per_second()
                ),
                BLUE,
            );
        }
    }
    fn shop(&mut self, ui: &ShopMenuState, catalog: &InventoryCatalog, souls: u64) {
        let x = (self.layout.width - 1000.) / 2.;
        let y = (self.layout.height - 620.) / 2.;
        self.rect(x, y, 1000., 620., INK);
        self.sprite(4, [x, y, 1000., 620.], [15., 6., 879., 543.]);
        let x = x + 44.;
        self.text(x, y + 32., 3., "SHOP", GOLD);
        self.text(x + 540., y + 36., 2., &format!("Souls  {souls}"), PAPER);
        for (dx, title) in [
            (0., "Item"),
            (490., "Price"),
            (680., "Stock"),
            (820., "Held"),
        ] {
            self.text(x + dx, y + 86., 2., title, GOLD);
        }
        if ui.entries.is_empty() {
            self.text(x, y + 140., 2., "Sold out", PAPER);
        }
        let first = ui.selected.saturating_sub(8);
        for (i, e) in ui.entries.iter().enumerate().skip(first).take(9) {
            let top = y + 124. + (i - first) as f32 * 39.;
            let selected = i == ui.selected;
            if selected {
                self.rect(x - 8., top - 6., 920., 31., [0.42, 0.26, 0.09, 0.8]);
            }
            let name = catalog
                .1
                .get(&e.item_id)
                .map(|item| item.name.chars().take(36).collect())
                .unwrap_or_else(|| format!("Item {}", e.item_id));
            self.text(x, top, 2., &name, PAPER);
            self.text(
                x + 490.,
                top,
                2.,
                &e.price.to_string(),
                if e.price > souls { RED } else { PAPER },
            );
            self.text(
                x + 680.,
                top,
                2.,
                &e.remaining
                    .map_or_else(|| "Unlimited".into(), |n| n.to_string()),
                PAPER,
            );
            self.text(
                x + 820.,
                top,
                2.,
                &self.character.bag().count(e.item_id).to_string(),
                PAPER,
            );
        }
        if let Some(e) = ui.entries.get(ui.selected) {
            let total = e.price.saturating_mul(ui.quantity.into());
            self.text(
                x,
                y + 490.,
                2.,
                &format!(
                    "{} / {}      Quantity < {} >      Total  {total}",
                    ui.selected + 1,
                    ui.entries.len(),
                    ui.quantity
                ),
                if total > souls { RED } else { GOLD },
            );
        }
        self.text(x, y + 526., 2., ui.notice, PAPER);
        self.text(
            x,
            y + 564.,
            2.,
            "Arrows / D-pad   Select     Enter / A   Buy     Esc / B   Back",
            GOLD,
        );
    }
    fn level_up(
        &mut self,
        ui: &LevelUpSession,
        assets: &LoadedPlayerAssets,
        enc: &Encounter,
        souls: u64,
    ) {
        let x = (self.layout.width - 1080.) / 2.;
        let y = (self.layout.height - 642.) / 2.;
        self.rect(x, y, 1080., 642., INK);
        self.sprite(4, [x, y, 1080., 642.], [15., 6., 879., 543.]);
        let x = x + 50.;
        self.text(x, y + 30., 3., "LEVEL UP", GOLD);
        let costs = &assets.kit.level_up_costs;
        let total = ui.total_cost(costs).unwrap_or_default();
        let level = ui.staged_attrs.soul_level();
        let next = costs.cost_for_next_level(level);
        let remaining = souls.saturating_sub(total);
        for (i, line) in [
            format!("Level             {} > {level}", ui.base_attrs.soul_level()),
            format!("Held Souls        {souls}"),
            format!("Remaining Souls   {remaining}"),
            format!("Required Souls    {total}"),
            format!(
                "Next Level        {}",
                next.map_or_else(|| "-".into(), |v| v.to_string())
            ),
        ]
        .iter()
        .enumerate()
        {
            self.text(
                x,
                y + 78. + i as f32 * 27.,
                2.,
                line,
                if i == 4 && next.is_some_and(|v| v > remaining) {
                    RED
                } else {
                    PAPER
                },
            );
        }
        for (i, label) in ATTRIBUTES.iter().enumerate() {
            let row = y + 232. + i as f32 * 33.;
            let old = ui.base_attrs.as_array()[i];
            let new = ui.staged_attrs.as_array()[i];
            let selected = !ui.focus_confirm && ui.selected_attr == i;
            if selected {
                self.rect(x - 10., row - 6., 400., 27., [0.52, 0.32, 0.1, 0.6]);
            }
            self.text(x, row, 2., &format!("{label}           {old:>3}  >"), PAPER);
            self.text(
                x + 268.,
                row,
                2.,
                &format!("{new:>3}"),
                if new > old { BLUE } else { PAPER },
            );
            if selected {
                self.text(x + 336., row, 2., "< >", GOLD);
            }
        }
        self.text(
            x,
            y + 544.,
            2.,
            "[ Confirm ]",
            if ui.focus_confirm { GOLD } else { PAPER },
        );
        self.text(
            x,
            y + 598.,
            1.8,
            "Up/Down  Select     Left/Right  Adjust     Enter/A  Confirm     Esc/B  Cancel",
            GOLD,
        );
        let before = assets.kit.character.loadout();
        let mut after = before.clone();
        after.attrs = ui.staged_attrs;
        let active = Some(&enc.sp_effects);
        let preview = |l: &PlayerLoadout| {
            let stats =
                ds2_core::stats::DerivedStats::from_attributes(&l.effective_attrs_with(active));
            let (d, load) = l.defense_and_load_with(active);
            let (hp, st) = l.derived_maxima_with(active);
            let ar = |left| {
                let hand = if left { l.left[0] } else { l.right[0] }.unwrap_or_else(|| l.unarmed());
                let two = l.two_handed()
                    && left == (l.stance() == ds2_core::equipment::WeaponStance::TwoHandedLeft);
                l.rating_with(hand, two, active).total_display() as f32
            };
            (
                load.roll_tier,
                [
                    hp as f32,
                    st,
                    load.load_percent,
                    stats.agility as f32,
                    stats.roll_iframes_60fps as f32,
                    d.max_poise,
                    d.physical_def,
                    d.elemental_def[0],
                    d.elemental_def[1],
                    d.elemental_def[2],
                    d.elemental_def[3],
                    ar(false),
                    ar(true),
                ],
            )
        };
        let (tier, old) = preview(before);
        let (new_tier, new) = preview(&after);
        let u = x + 510.;
        self.text(u, y + 32., 2., "PLAYER STATUS", GOLD);
        for (i, title) in [
            "Max HP",
            "Max Stamina",
            "Equip Load %",
            "Agility",
            "Roll i-f (60Hz)",
            "Poise",
            "Physical DEF",
            "Magic DEF",
            "Fire DEF",
            "Lightning DEF",
            "Dark DEF",
            "Right Hand AR",
            "Left Hand AR",
        ]
        .iter()
        .enumerate()
        {
            self.field(u, y + 78. + i as f32 * 35., title, old[i], new[i], i == 2);
        }
        self.text(
            u,
            y + 544.,
            2.,
            &format!("Roll  {tier:?} > {new_tier:?}"),
            if tier == new_tier { PAPER } else { BLUE },
        );
    }
    fn ownership(&mut self, x: f32, y: f32, id: u32) {
        let c = self.character;
        let slots = c
            .equipped_slots(id)
            .iter()
            .map(|&s| LABELS[s])
            .collect::<Vec<_>>()
            .join(", ");
        self.text(
            x,
            y,
            1.7,
            &format!(
                "Owned {}   Equipped {}   Available {}",
                c.bag().count(id),
                c.equipped_count(id),
                c.available_count(id)
            ),
            PAPER,
        );
        if !slots.is_empty() {
            self.text(x, y + 21., 1.6, &format!("Equipped in {slots}"), GOLD);
        }
        if let Some(n) = c.bag().entries.get(&id).and_then(|e| e.charges) {
            self.text(x + 260., y + 21., 1.6, &format!("Charges {n}"), BLUE);
        }
    }
    fn menu(
        &mut self,
        m: &EquipmentMenuState,
        l: &PlayerLoadout,
        c: &InventoryCatalog,
        enc: &Encounter,
        current_stamina: f32,
    ) {
        let x = (self.layout.width - 1216.) / 2.;
        let y = (self.layout.height - 642.) / 2.;
        if m.mode == MenuMode::TopBar {
            let start = x + 304.;
            self.sprite(4, [start - 36., y, 680., 40.], [4., 585., 806., 36.]);
            for (i, src) in [
                [9., 631., 70., 67.],
                [99., 629., 55., 70.],
                [169., 643., 70., 49.],
                [248., 634., 59., 65.],
                [318., 638., 63., 61.],
                [390., 637., 70., 58.],
            ]
            .into_iter()
            .enumerate()
            {
                let u = start + i as f32 * 102.;
                self.sprite(4, [u, y + 12., 88., 88.], [469., 643., 48., 48.]);
                if i == m.tab {
                    self.sprite(4, [u - 6., y + 6., 100., 100.], [483., 780., 62., 62.]);
                }
                self.sprite(
                    4,
                    [u + 44. - src[2] / 2., y + 56. - src[3] / 2., src[2], src[3]],
                    src,
                );
            }
            self.sprite(
                4,
                [start + 172., y + 106., 262., 36.],
                [795., 686., 222., 33.],
            );
            let label = EquipmentMenuState::TABS[m.tab];
            self.text(
                start + 303. - label.len() as f32 * 6.,
                y + 116.,
                2.,
                label,
                PAPER,
            );
            return;
        }
        self.sprite(4, [x, y, 1216., 642.], [15., 6., 879., 543.]);
        self.text(x + 30., y + 22., 3., EquipmentMenuState::TABS[m.tab], GOLD);
        if matches!(
            m.mode,
            MenuMode::PlayerStatus | MenuMode::SlotSelect | MenuMode::ItemPicker
        ) {
            self.text(
                x + 520.,
                y + 28.,
                2.,
                &format!("Soul Level {}", l.attrs.soul_level()),
                GOLD,
            );
        }
        if m.mode == MenuMode::Inventory {
            let items = m.browser(c, self.character);
            self.text(
                x + 285.,
                y + 29.,
                2.,
                &format!(
                    "< {} >   {} / {}",
                    EquipmentMenuState::GROUPS[m.category],
                    (m.cursor + 1).min(items.len()),
                    items.len()
                ),
                PAPER,
            );
            if items.is_empty() {
                self.text(
                    x + 35.,
                    y + 110.,
                    2.,
                    "No owned items in this category.",
                    PAPER,
                );
            }
            let start = m.cursor / PAGE * PAGE;
            for (i, item) in items.iter().skip(start).take(PAGE).enumerate() {
                self.gear_cell(
                    x + 35. + (i % 6) as f32 * 106.,
                    y + 100. + (i / 6) as f32 * 116.,
                    94.,
                    Some(item.gear),
                    start + i == m.cursor,
                );
            }
            if let Some(item) = items.get(m.cursor) {
                self.text(
                    x + 700.,
                    y + 103.,
                    2.,
                    &item.name.chars().take(38).collect::<String>(),
                    GOLD,
                );
                let id = item.gear.id();
                self.ownership(x + 700., y + 143., id);
                self.description(x + 700., y + 220., y + 560., &item.description);
            }
            self.text(
                x + 34.,
                y + 590.,
                2.,
                "Left/right category   Up/down item   Q/E page   Esc/B back",
                GOLD,
            );
            return;
        }
        if m.mode == MenuMode::PlayerStatus {
            let active = Some(&enc.sp_effects);
            let current_hp = enc.player.hp;
            let a = l.effective_attrs_with(active);
            let e = l.effects_with(active);
            let (d, b) = l.defense_and_load_with(active);
            let (hp, st) = l.derived_maxima_with(active);
            for (i, (label, v)) in ATTRIBUTES.into_iter().zip(a.as_array()).enumerate() {
                self.text(
                    x + 45.,
                    y + 93. + i as f32 * 42.,
                    2.,
                    &format!("{label}   {v:3}  ({:+})", e.attributes[i]),
                    PAPER,
                );
            }
            for (i, line) in [
                format!("HP {current_hp}/{hp}   Stamina {current_stamina:.1}/{st:.1}"),
                format!(
                    "Load {:.1} / {:.1}   {:.1}%",
                    b.equipped_weight, b.max_equip_load, b.load_percent
                ),
                format!("{:?}   Poise {:.1}", b.roll_tier, d.max_poise),
                format!("Physical DEF {:.1}", d.physical_def),
                format!(
                    "Slash / Strike / Thrust {:.0} / {:.0} / {:.0}",
                    d.slash_def.unwrap_or_default(),
                    d.strike_def.unwrap_or_default(),
                    d.thrust_def.unwrap_or_default()
                ),
                format!("Element DEF {:.0?}", d.elemental_def),
                format!("Status RES {:.0?}", e.status_resist),
                format!("Stamina regen {:.2}/s", b.stamina_regen_per_sec),
                format!("HP/s {:+.2}   Poise {:+.1}", e.hp_per_second, e.bonus_poise),
                format!(
                    "HP {:+.1}%   Stamina {:+.1}%",
                    100. * e.hp_bonus_ratio,
                    100. * e.stamina_bonus_ratio
                ),
                format!(
                    "Capacity {:+.1}%  Recovery {:+.1}%",
                    100. * e.equip_load_bonus_ratio,
                    100. * e.stamina_regen_bonus_ratio
                ),
                format!("AR bonuses {:.0?}", e.attack),
                format!(
                    "DEF {:+.0}  Element {:.0?}",
                    e.physical_def, e.bonus_elemental_def
                ),
            ]
            .iter()
            .enumerate()
            {
                self.text(
                    x + 327.,
                    y + 93. + i as f32 * 34.,
                    2.,
                    line,
                    if i >= 6 { BLUE } else { PAPER },
                );
            }
            for (i, label) in LABELS[..6].iter().enumerate() {
                let ar = if let Some(Gear::Hand(w)) = l.equipped(i) {
                    l.rating_with(
                        w,
                        l.two_handed()
                            && i % 3 == l.active_slot(i >= 3)
                            && (i >= 3)
                                == (l.stance() == ds2_core::equipment::WeaponStance::TwoHandedLeft),
                        active,
                    )
                    .total_display()
                } else {
                    0
                };
                self.text(
                    x + 919.,
                    y + 93. + i as f32 * 42.,
                    2.,
                    &format!("{label}  AR {ar}"),
                    PAPER,
                );
            }
            self.effect_lines(x + 905., y + 355., l, c, enc);
            self.text(x+45.,y+570.,1.6,"DEF   Magic / Fire / Lightning / Dark       RES   Poison / Bleed / Petrify / Curse",GOLD);
            return;
        }
        if matches!(
            m.mode,
            MenuMode::Messages | MenuMode::Options | MenuMode::System
        ) {
            self.text(
                x + 42.,
                y + 109.,
                2.,
                match m.mode {
                    MenuMode::Messages => "No messages.   Esc / B returns to the menu.",
                    MenuMode::Options => {
                        "F4 debug HUD    F2 collision view    C camera    T bind pose"
                    }
                    _ => "Tab / Start close menu    F10 release cursor or exit viewer",
                },
                PAPER,
            );
            return;
        }
        for (i, label) in LABELS.iter().enumerate() {
            let u = x + 24. + (i % 8) as f32 * 84.;
            let v = y + 58. + (i / 8) as f32 * 72.;
            self.gear_cell(u, v, 56., l.equipped(i), i == m.slot);
            let active = i < 6 && l.active_slot(i >= 3) == i % 3
                || i >= 14 && l.active_belt_slot() == Some(i - 14);
            self.text(
                u + 3.,
                v + 58.,
                1.45,
                label,
                if active { GOLD } else { PAPER },
            );
        }
        let items = c.picker(m.slot, self.character);
        let picking = m.mode == MenuMode::ItemPicker;
        let current = l.equipped(m.slot);
        let candidate = if picking {
            if items.is_empty() {
                let category = match m.slot {
                    0..6 => "weapons or shields",
                    6..10 => "compatible armor",
                    10..14 => "rings",
                    _ => "belt items",
                };
                self.text(
                    x + 30.,
                    y + 317.,
                    2.,
                    &format!("No owned {category}."),
                    PAPER,
                );
                self.text(x + 30., y + 360., 2., "Esc / B  Back", GOLD);
                return;
            }
            let start = m.cursor / PAGE * PAGE;
            self.text(
                x + 260.,
                y + 27.,
                2.,
                &format!("Inventory  {} / {}", m.cursor + 1, items.len()),
                PAPER,
            );
            for (i, item) in items.iter().skip(start).take(PAGE).enumerate() {
                self.gear_cell(
                    x + 26. + (i % 6) as f32 * 110.,
                    y + 278. + (i / 6) as f32 * 82.,
                    76.,
                    Some(item.item.gear),
                    start + i == m.cursor,
                );
                if item.eligibility.is_err() || item.equipped_slots.contains(&m.slot) {
                    let color = if item.eligibility.is_err() { RED } else { BLUE };
                    self.rect(
                        x + 26. + (i % 6) as f32 * 110.,
                        y + 349. + (i / 6) as f32 * 82.,
                        76.,
                        4.,
                        color,
                    );
                }
            }
            items.get(m.cursor).map(|i| i.item)
        } else {
            self.text(
                x + 26.,
                y + 317.,
                2.,
                "Choose a slot to browse compatible gear",
                PAPER,
            );
            self.text(
                x + 26.,
                y + 355.,
                2.,
                "Gold labels mark active hands and belt slot",
                GOLD,
            );
            current.and_then(|g| c.get(g))
        };
        self.text(x+22.,y+614.,1.8,"WASD / D-pad   Enter / A select   X remove   Q E / LB RB page   Esc / B back   Tab / Start close",GOLD);
        let u = x + 727.;
        let Some(item) = candidate else {
            self.text(u, y + 26., 2., "Empty", GOLD);
            return;
        };
        let gear = item.gear;
        self.ownership(u, y + 465., gear.id());
        let after = match self.character.preview_equip(c, m.slot, Some(gear.id())) {
            Ok(l) => l,
            Err(reason) => {
                self.text(
                    u,
                    y + 24.,
                    2.,
                    &item.name.chars().take(38).collect::<String>(),
                    GOLD,
                );
                self.text(u, y + 72., 1.9, &reason.to_string(), RED);
                self.description(u, y + 120., y + 448., &item.description);
                return;
            }
        };
        let (d, a) = l.defense_and_load();
        let (e, b) = after.defense_and_load();
        let (str_req, dex) = gear.requirements();
        let cat = match gear {
            Gear::Hand(w) if w.class.is_shield() => "Shield",
            Gear::Hand(_) => "Weapon",
            Gear::Armor(_) => LABELS[m.slot],
            Gear::Ring(_) => "Ring",
            Gear::Belt(_) => "Item",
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
            if str_req > l.effective_attrs().strength || dex > l.effective_attrs().dexterity {
                RED
            } else {
                BLUE
            },
        );
        let (hp, stamina) = l.derived_maxima();
        let (new_hp, new_stamina) = after.derived_maxima();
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
        self.sprite(4, [u, y + 388., 453., 3.], [5., 573., 710., 4.]);
        let old = l.effects();
        let new = after.effects();
        for (i, (title, before, next)) in [
            ("Physical DEF", d.physical_def, e.physical_def),
            (
                "Element DEF",
                d.elemental_def.iter().sum(),
                e.elemental_def.iter().sum(),
            ),
            ("HP/s", old.hp_per_second, new.hp_per_second),
        ]
        .into_iter()
        .enumerate()
        {
            self.field(u, y + 398. + i as f32 * 21., title, before, next, false);
        }
        let mut pos = x + 25.;
        for (i, label) in ATTRIBUTES.iter().enumerate() {
            let delta = new.attributes[i] - old.attributes[i];
            if delta != 0 {
                self.text(
                    pos,
                    y + 594.,
                    1.4,
                    &format!("{label}{delta:+}"),
                    if delta > 0 { BLUE } else { RED },
                );
                pos += 72.;
            }
        }
        self.description(u, y + 514., y + 590., &item.description);
    }
    fn description(&mut self, u: f32, mut top: f32, bottom: f32, description: &str) {
        let mut line = String::new();
        for word in description.split_whitespace() {
            if line.chars().count() + word.chars().count() > 45 {
                self.text(u, top, 1.65, &line, PAPER);
                line.clear();
                top += 17.;
                if top > bottom {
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

    level: Option<&LevelUpSession>,
    shop: Option<&ShopMenuState>,
    p: &PlayerCharacterController,
    enc: &Encounter,
    guard_frame: Option<u32>,
    debug: bool,
) {
    let (w, h) = renderer.surface_size().unwrap_or((1280, 720));
    let layout = HudLayout::new(w, h);
    let mut ui = Canvas {
        catalog: &assets.kit.catalog,
        character: &assets.kit.character,
        layout,
        hud,
        gpu,
        renderer,
        vfs,
    };
    let souls = assets.kit.character.wallet().souls;
    let l = assets.kit.character.loadout();
    let catalog = &assets.kit.catalog;
    if let Some(shop) = shop {
        ui.shop(shop, catalog, souls);
        return;
    }
    if let Some(level) = level {
        ui.level_up(level, assets, enc, souls);
        return;
    }
    if m.captures() {
        ui.menu(m, l, catalog, enc, p.stamina);
        return;
    }
    let (w, h) = (layout.width, layout.height);
    ui.sprite(1, [14., 17., 118., 84.], [1., 2., 118., 84.]);
    for (y, ratio, src) in [
        (
            40.,
            enc.player.hp as f32 / enc.max_hp as f32,
            [35., 95., 61., 10.],
        ),
        (58., p.stamina / p.max_stamina.max(1.), [35., 112., 61., 6.]),
    ] {
        ui.sprite(1, [92., y - 4., 326., src[3] + 8.], [156., 15., 95., 8.]);
        ui.sprite(1, [96., y, 318. * ratio.clamp(0., 1.), src[3]], src);
    }
    for (dx, dy, id) in [
        (0., -1., l.spell),
        (-1., 0., l.left[0].map(|w| w.item_id)),
        (1., 0., l.right[0].map(|w| w.item_id)),
    ] {
        let x = 99. + dx * 72.;
        let y = h - 183. + dy * 72.;
        ui.cell(x, y, 68., id.map(|id| (id, id)), false);
    }
    ui.gear_cell(
        99.,
        h - 111.,
        68.,
        l.active_belt_item().map(Gear::Belt),
        false,
    );
    if let Some(item) = l.primary().and_then(|v| catalog.get(Gear::Hand(v))) {
        ui.text(30., h - 32., 2., &item.name, GOLD);
    }
    // Keep the end caps at native aspect while stretching the center.
    for (x, width, u, span) in [
        (251., 15., 3., 12.),
        (236., 188., 15., 3.),
        (48., 15., 18., 12.),
    ] {
        ui.sprite(3, [w - x, h - 72., width, 42.], [u, 1., span, 35.]);
    }
    ui.sprite(3, [w - 242., h - 66., 30., 30.], [0., 38., 26., 26.]);
    ui.text(w - 198., h - 58., 2., &format!("Souls {souls:>7}"), PAPER);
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
        use ds2_core::timeact::CancelKind::*;
        let state = p.playback_state;
        let item = enc
            .item_use
            .route()
            .and_then(|route| route.graph.playback.as_ref());
        let guard = guard_frame
            .filter(|_| item.is_none())
            .and_then(|_| assets.guard_clip())
            .and_then(|k| assets.clips.get(k)?.clip_id);
        let clip = item
            .map(|play| play.selection.clip as i32)
            .or_else(|| p.action_clip(state))
            .or(guard)
            .or_else(|| assets.pose_summary.map(|s| s.2));
        let sample = if let Some(play) = item {
            assets
                .timelines
                .get(&(play.selection.clip as i32))
                .map(|timeline| {
                    let mut s = ds2_core::timeact::TimeActRunner(timeline)
                        .sample((play.elapsed - play.speed / 60.).max(0.), play.elapsed);
                    s.speed = play.speed;
                    s
                })
        } else if let (Some(frame), Some(id), None) = (guard_frame, guard, p.action_clip(state)) {
            assets
                .timelines
                .get(&id)
                .map(|a| ds2_core::timeact::TimeActRunner(a).sample(0., frame as f32 / 60.))
        } else {
            p.bound_sample(state).or_else(|| {
                let playback = assets.graph.playback.as_ref()?;
                let id = clip.filter(|&id| id == playback.selection.clip as i32)?;
                let t = playback.elapsed;
                Some(
                    ds2_core::timeact::TimeActRunner(assets.timelines.get(&id)?)
                        .sample((t - 1. / 60.).max(0.), t),
                )
            })
        };
        let mut flags = String::new();
        if p.active_hands().contains(&true) {
            flags.push_str(" [HIT]")
        }
        if p.combat_snapshot().is_invulnerable() {
            flags.push_str(" [IFRAME]")
        }
        if state.is_parry_active() {
            flags.push_str(" [PARRY]")
        }
        let total = clip
            .and_then(|id| assets.clips_by_id.get(&id))
            .and_then(|name| assets.clips.get(name))
            .map_or(0, |c| c.duration_frames_60hz());
        let (source, frame) = if let Some(s) = sample {
            flags.push_str(&format!(" [SPD:{:.2}]", s.speed));
            if s.poise.is_some() {
                flags.push_str(" [POISE]")
            }
            let mut allowed = vec![];
            if (0..4).any(|i| s.allows(Combo(i))) {
                allowed.push("COMBO")
            }
            for (kind, label) in [(Roll, "ROLL"), (Guard, "GUARD"), (Move, "MOVE")] {
                if s.allows(kind) {
                    allowed.push(label)
                }
            }
            if !allowed.is_empty() {
                flags.push_str(&format!(" [CANCEL:{}]", allowed.join("/")))
            }
            (
                format!("TAE {}", s.timeline.id),
                (s.now * 60.).round() as u32,
            )
        } else {
            (
                clip.and_then(|id| assets.timelines.get(&id))
                    .map_or_else(|| "-".into(), |t| format!("TAE {} [SPD:1.00]", t.id)),
                state.current_frame(),
            )
        };
        let route = if let Some((node, layers, id)) = assets.pose_summary {
            let state = if guard.is_some() {
                assets.guard_route.as_ref().map(|r| {
                    if r.hold.path.last() == Some(&node) {
                        r.hold.path[0]
                    } else {
                        r.start.path[0]
                    }
                })
            } else if matches!(state, ds2_core::ActionState::StanceSwitch { .. }) {
                assets.swap.as_ref().map(|s| s.filter)
            } else {
                assets
                    .graph_pose
                    .iter()
                    .chain(assets.graph_arms.iter().flatten())
                    .find(|p| p.node == node)
                    .map(|p| p.switch)
                    .or_else(|| assets.graph_routes.get(&id).map(|r| r.state))
                    .or_else(|| {
                        assets
                            .motions
                            .get(&id)
                            .and_then(|r| r.state_node(&assets.graph))
                    })
            };
            format!("NMB S{} N{node} L{layers}", state.unwrap_or(node))
        } else {
            "NMB UNMAPPED".into()
        };
        let enemy = enc
            .enemies
            .iter()
            .find(|e| enc.lock.0 == Some(e.id))
            .or_else(|| enc.enemies.iter().find(|e| e.attacking()))
            .and_then(|e| e.graph.as_ref()?.playback.as_ref())
            .and_then(|p| p.selection.path.last())
            .map_or_else(String::new, |id| format!("  EN NMB N{id}"));
        let id = clip
            .or_else(|| assets.pose_summary.map(|(_, _, id)| id))
            .map_or_else(|| "-".into(), |id| id.to_string());
        ui.text(
            34.,
            114.,
            1.6,
            &format!("Clip {id} {source} f{frame:02}/{total:02}{flags}"),
            PAPER,
        );
        ui.text(
            34.,
            94.,
            1.7,
            &format!(
                "Regen {:.2}/s   Load {:.1}%   {route}{enemy}",
                p.recovery_rate(enc.blocking),
                p.equip_load.load_percent
            ),
            PAPER,
        );
        ui.text(
            34.,
            EFFECTS_Y,
            1.5,
            &format!(
                "DEF M/F/L/D {:.0?}   RES Poison/Bleed/Petrify/Curse {:.0?}   STA {:.2}/s",
                enc.player.defense.elemental_def,
                l.effects_with(Some(&enc.sp_effects)).status_resist,
                p.equip_load.stamina_regen_per_sec
            ),
            PAPER,
        );
        ui.effect_lines(34., EFFECTS_Y + 20., l, catalog, enc);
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
    let mut assets = crate::load_player_assets(&vfs).unwrap();
    let gear = assets.kit.catalog.0[6]
        .iter()
        .find(|i| matches!(i.gear,Gear::Belt(b) if b.special_reset))
        .unwrap()
        .gear;
    let id = gear.id();
    assets
        .kit
        .character
        .acquire(id, 1, &assets.kit.consumables.items);
    assets
        .kit
        .character
        .equip(&assets.kit.catalog, 23, Some(id))
        .unwrap();
    while assets.kit.character.consume_one(id) {}

    assert_eq!(assets.kit.character.loadout().active_belt_slot(), Some(9));
    let renderer = Renderer::new_headless(true).unwrap();
    let mut gpu = GpuScene::upload(
        &renderer,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        &Default::default(),
        &[],
    )
    .unwrap();
    let p = PlayerCharacterController::new(
        Vec3::ZERO,
        100.,
        assets.kit.character.loadout().defense_and_load().1,
    );
    let enc = Encounter::default();
    for id in [1, 2, 3, 4, 1000000, 21100100, 40030000] {
        assert!(gpu.cache_hud_image(&renderer, id, || texture(&vfs, id)));
        assert!(gpu.cache_hud_image(&renderer, id, || panic!("cached icon decoded twice")));
    }
    for (mode, slot) in [
        MenuMode::Closed,
        MenuMode::TopBar,
        MenuMode::Inventory,
        MenuMode::PlayerStatus,
        MenuMode::Messages,
        MenuMode::Options,
        MenuMode::System,
        MenuMode::SlotSelect,
        MenuMode::ItemPicker,
    ]
    .into_iter()
    .map(|m| (m, 23))
    .chain([
        (MenuMode::ItemPicker, 0),
        (MenuMode::ItemPicker, 10),
        (MenuMode::ItemPicker, 6),
        (MenuMode::ItemPicker, 3),
        (MenuMode::ItemPicker, 11),
    ]) {
        if matches!(slot, 3 | 11) {
            let id = assets.kit.catalog.items(slot)[0].gear.id();
            assert_eq!(
                assets
                    .kit
                    .character
                    .acquire(id, 1, &assets.kit.consumables.items),
                1
            );
        }
        let mut hud = Hud::default();
        draw(
            &renderer,
            &mut gpu,
            &mut hud,
            &vfs,
            &assets,
            &EquipmentMenuState {
                mode,
                slot,
                category: 4,
                ..Default::default()
            },
            None,
            None,
            &p,
            &enc,
            None,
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

// Reserve three fixed rows after the clip. Active effects grow below this block.
const ESD_Y: f32 = 135.;
const ROW_HEIGHT: f32 = 20.;
const EFFECTS_Y: f32 = ESD_Y + 3. * ROW_HEIGHT;
pub(super) fn draw_ezstate(hud: &mut Hud, ez: &EzStateRuntime<'_>, debug: bool, layout: HudLayout) {
    let w = &ez.world;
    let mut rows = vec![];
    if let Some(d) = w
        .dialogue
        .as_ref()
        .or_else(|| w.bonfire.resting.then_some(&w.bonfire.menu))
    {
        if let Some(line) = &d.message {
            for line in line.text.lines() {
                let mut row = String::new();
                for word in line.split_whitespace() {
                    if row.chars().count() + word.chars().count() > 76 && !row.is_empty() {
                        rows.push((std::mem::take(&mut row), PAPER));
                    }
                    if !row.is_empty() {
                        row.push(' ');
                    }
                    row.push_str(word);
                }
                rows.push((row, PAPER));
            }
        }
        for (index, c) in d.choices.iter().enumerate() {
            rows.push((
                c.label.text.clone(),
                if index == d.selected { GOLD } else { PAPER },
            ));
        }
    } else if let Some(prompt) = &w.prompt {
        let label = &prompt.label.text;
        rows.push((
            label
                .split_once(':')
                .map_or(label.as_str(), |(_, s)| s)
                .trim()
                .to_owned(),
            GOLD,
        ));
    }
    if !rows.is_empty() {
        let y = 0.84 - 0.038 * (rows.len().min(12) as f32);
        hud.bar([0.105, y - 0.017, 0.79, 0.86 - y], 1., INK);
        for (i, (row, color)) in rows.iter().take(12).enumerate() {
            let px = 0.00165_f32.min(0.76 / (row.chars().count().max(1) as f32 * 6.));
            hud.text(
                [
                    0.5 - 3. * px * row.chars().count() as f32,
                    y + i as f32 * 0.038,
                ],
                [px, 0.00285],
                row,
                *color,
            );
        }
    }
    if debug {
        let summary = &ez.debug;
        let ids = summary
            .focused
            .iter()
            .chain(summary.active.iter().map(|(_, at)| at))
            .take(3)
            .map(|at| format!("{}/{}", at.group, at.state))
            .collect::<Vec<_>>()
            .join(" ");
        let unknown = summary
            .unhandled
            .keys()
            .skip((summary.ticks as usize / 180 % summary.unhandled.len().div_ceil(5).max(1)) * 5)
            .take(5)
            .map(|(b, id)| format!("{b}/{id}"))
            .collect::<Vec<_>>()
            .join(" ");
        for (i, line) in [
            format!(
                "ESD {} files {} event {} talk  {ids}",
                summary.scripts,
                summary.active.len() - summary.active_talk,
                summary.active_talk
            ),
            format!(
                "Prompt {}  Lit {}  Fire {}  Rest {}  Faults {}",
                w.prompt
                    .as_ref()
                    .map_or_else(|| "-".into(), |p| p.label.id.to_string()),
                summary.lit,
                w.bonfire
                    .active
                    .map_or_else(|| "-".into(), |id| id.to_string()),
                w.bonfire.resting,
                summary.faults.len()
            ),
            format!(
                "Stub {} hits {} IDs  {unknown}",
                summary.unhandled_count(),
                summary.unhandled.len()
            ),
        ]
        .iter()
        .enumerate()
        {
            hud.text(
                [
                    34. / layout.width,
                    (ESD_Y + i as f32 * ROW_HEIGHT) / layout.height,
                ],
                [1.5 / layout.width, 1.5 / layout.height],
                line,
                PAPER,
            );
        }
    }
}
