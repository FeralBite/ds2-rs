use ds2_core::equipment::*;
pub fn loadout() -> PlayerLoadout {
    let mut l = PlayerLoadout::new(
        ds2_core::Attributes::default(),
        EquippedWeapon {
            id: 0,
            item_id: 0,
            model: 0,
            name: "Unarmed",
            class: WeaponClass::Other(0),
            graph: Default::default(),
            guard: Default::default(),
            extra: ds2_core::morpheme_runtime::ExtraMotions {
                left: [
                    (1_010_001, [1.; 2]),
                    (1_010_002, [1.; 2]),
                    (1_010_003, [1.; 2]),
                    (1_010_003, [1.; 2]),
                ],
                support: [(0, [1.; 2]), (1_010_003, [1.; 2])],
            },
            stamina: 12.,
            costs: [[1.; 10]; 3],
            speeds: [[[1.; 2]; 7]; 3],
            // Synthetic motion identifiers for simulations without regulation.
            motions: [[
                1_010_001, 1_010_002, 1_010_004, 1_010_005, 1_010_001, 1_010_001, 1_010_001,
            ]; 3],
            spec: WeaponSpec {
                req_str: 0,
                req_dex: 0,
                req_int: 0,
                req_fth: 0,
                base_damage: ElementalSplit {
                    physical: 12.,
                    ..Default::default()
                },
                scaling: Default::default(),
                physical_type: PhysicalDamageType::Strike,
                poise_damage: 5.,
                counter_strength: 100,
                weight: 0.,
            },
        },
    );
    l.palm_sockets = [Some(1), Some(2)];
    l
}
