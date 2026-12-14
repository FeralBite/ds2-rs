//! Local retail integration test loading real `PARAM`/`FMG` data from `DS2_GAME_DIR`.
//!
//! Marked `#[ignore]` so GitHub Actions CI passes without copyrighted retail assets.

use ds2_formats::{FmgTable, ParamDef, ParamTable, RegulationKeyConfig, unwrap_regulation_archive};
use ds2_vfs::{DS2_GAME_DIR_ENV, VfsPath, VirtualFileSystem, resolve_game_dir_from_env};

#[test]
#[ignore = "requires local DS2_GAME_DIR retail Dark Souls II: SotFS installation"]
fn loads_real_retail_param_and_fmg_from_ds2_game_dir() {
    let game_dir = resolve_game_dir_from_env()
        .unwrap_or_else(|e| panic!("set {DS2_GAME_DIR_ENV} to run this test: {e}"));

    let mut vfs = VirtualFileSystem::new();
    vfs.mount_game_dir(&game_dir)
        .expect("mount retail DS2_GAME_DIR");

    // 1. Decode loose retail Param/KeyConfigParam.param (64-bit SotFS PARAM)
    let key_cfg_bytes = vfs
        .read_decompressed(&VfsPath::parse("param/KeyConfigParam.param").unwrap())
        .expect("read param/KeyConfigParam.param");
    let key_cfg_table = ParamTable::parse(&key_cfg_bytes).expect("parse KeyConfigParam.param");
    assert_eq!(key_cfg_table.param_type, "KEY_CONFIG_PARAM");
    assert!(!key_cfg_table.rows.is_empty());

    let mut key_cfg_def = ParamDef::new("KEY_CONFIG_PARAM", 2);
    for idx in 0..76 {
        key_cfg_def = key_cfg_def
            .with_def_str(&format!("u8 Key{idx:02}"))
            .unwrap();
    }
    let first_id = key_cfg_table.rows[0].id;
    let decoded_row = key_cfg_table
        .decode_row(&key_cfg_bytes, first_id, &key_cfg_def)
        .expect("decode KeyConfigParam row");
    assert_eq!(decoded_row.fields.len(), 76);

    // 2. Decode real retail UTF-16LE FMG from GameDataEbl
    let fmg_candidates = [
        "menu/text/english/mapevent.fmg",
        "menu/text/english/bloodmes/m10_04_00_00.fmg",
    ];
    let fmg_bytes = fmg_candidates
        .iter()
        .find_map(|p| {
            VfsPath::parse(p)
                .ok()
                .and_then(|vp| vfs.read_decompressed(&vp).ok())
        })
        .expect("read retail English FMG from VFS");
    let fmg = FmgTable::parse(&fmg_bytes).expect("parse retail FMG");
    assert!(fmg.version == 1 || fmg.version == 2);
    assert!(!fmg.is_empty());
    let (sample_id, sample_text) = fmg.iter().next().expect("at least one FMG entry");
    assert_eq!(fmg.lookup(sample_id), Some(sample_text));

    // 3. Optionally unwrap enc_regulation.bnd.dcx if DS2_REGULATION_AES_KEY is provided
    if let Ok(reg_key) = RegulationKeyConfig::from_env() {
        let enc_bytes = vfs
            .read("enc_regulation.bnd.dcx")
            .expect("read enc_regulation.bnd.dcx");
        let archive =
            unwrap_regulation_archive(&enc_bytes, &reg_key).expect("unwrap enc_regulation.bnd.dcx");
        assert!(!archive.is_empty());
    }
}
