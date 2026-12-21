use super::*;

#[test]
fn memory_paths_are_canonical_and_cannot_escape() {
    let mut source = MemorySource::new("assets");
    source
        .insert(r"\MeNu\\Text//ENGLISH/Item.FMG", b"item")
        .unwrap();
    let mut vfs = VirtualFileSystem::new();
    for raw in [
        "",
        "   ",
        "/",
        r"\/\",
        "/ /",
        ".",
        "..",
        "a/./b",
        r"a\\..\b",
        "a//../b",
        "a/.. /b",
        "a/C:secret",
        "a/\0b",
    ] {
        assert!(
            matches!(source.insert(raw, b"x"), Err(VfsError::InvalidPath(_))),
            "{raw:?}"
        );
        assert!(
            matches!(vfs.read(raw), Err(VfsError::InvalidPath(_))),
            "{raw:?}"
        );
    }
    vfs.mount(BASE_DIR_PRIORITY, source);
    assert_eq!(vfs.read("menu/text/english/item.fmg").unwrap(), b"item");
    assert_eq!(
        vfs.resolve_layer(r"//menu\TEXT///English/item.fmg/")
            .unwrap(),
        "assets"
    );

    use serde::de::value::{Error, StrDeserializer};
    let parse = |raw| VfsPath::deserialize(StrDeserializer::<Error>::new(raw));
    assert!(parse("../escape").is_err());
    assert_eq!(parse(r"A\\B").unwrap().as_str(), "a/b");
}

#[test]
fn regulation_and_text_follow_layer_priority_before_compression() {
    let mut retail = MemorySource::new("retail");
    retail.insert("enc_regulation.bnd.dcx", b"raw").unwrap();
    retail
        .insert("menu/text/english/itemname.fmg", b"base")
        .unwrap();
    retail
        .insert("menu/text/french/bloodmes/map.fmg", b"fallback")
        .unwrap();
    retail
        .insert("menu/text/english/menu.bnd.dcx", b"retail archive")
        .unwrap();
    let mut vfs = VirtualFileSystem::new();
    vfs.mount(BASE_ARCHIVE_PRIORITY, retail);
    assert_eq!(vfs.read_regulation().unwrap(), b"raw");
    assert_eq!(
        vfs.read_localized_text("english", "itemname.fmg").unwrap(),
        b"base"
    );

    let mut overlay = MemorySource::new("mod");
    overlay
        .insert("ENC_REGULATION.BND.DCX", b"DCX\0untouched")
        .unwrap();
    overlay
        .insert(
            r"MENU\TEXT\english\itemname.fmg.dcx",
            ds2_formats::dcx::encode_dcx_dflt(b"override"),
        )
        .unwrap();
    overlay
        .insert("menu/text/english/menu.bnd.dcx", b"mod archive")
        .unwrap();
    vfs.mount(MOD_BASE_PRIORITY, overlay);
    assert_eq!(vfs.read_regulation().unwrap(), b"DCX\0untouched");
    assert_eq!(
        vfs.read_localized_text("English", "ItemName.fmg").unwrap(),
        b"override"
    );
    assert_eq!(
        vfs.read_localized_text("english", "menu.bnd.dcx").unwrap(),
        b"mod archive"
    );
    assert_eq!(
        vfs.read_localized_text("french", r"bloodmes\map.fmg")
            .unwrap(),
        b"fallback"
    );
    assert!(matches!(
        vfs.read_localized_text("english", "missing.fmg"),
        Err(VfsError::NotFound(_))
    ));
    for (lang, file) in [
        ("", "x"),
        ("en/us", "x"),
        ("..", "x"),
        ("en", "../x"),
        ("en", "/"),
    ] {
        assert!(matches!(
            vfs.read_localized_text(lang, file),
            Err(VfsError::InvalidPath(_))
        ));
    }
}

fn read_config(source: &MemorySource, path: &str) -> String {
    String::from_utf8(source.read_bytes(&VfsPath::parse(path).unwrap()).unwrap()).unwrap()
}

fn validate_configs(entries: &[(&str, &str, &str)]) -> Result<(), VfsError> {
    let mut source = MemorySource::new("mods");
    let folders: Vec<_> = entries.iter().map(|entry| entry.0).collect();
    source.insert("load_order.toml", format!("mods = {folders:?}"))?;
    for (folder, name, dependencies) in entries {
        source.insert(
            &format!("{folder}/mod.toml"),
            format!(
                "name = {name:?}\nversion = '1'\nauthor = 'test'\ndependencies = {dependencies}"
            ),
        )?;
    }
    let mut vfs = VirtualFileSystem::new();
    for folder in LoadOrder::from_toml_str(&read_config(&source, "load_order.toml"))?.mods {
        let text = read_config(&source, &format!("{folder}/mod.toml"));
        vfs.loaded_mods.push(LoadedMod {
            root: folder.clone().into(),
            folder_name: folder,
            priority: MOD_BASE_PRIORITY + vfs.loaded_mods.len() as i32,
            manifest: Some(ModManifest::from_toml_str(&text)?),
        });
    }
    vfs.validate_mod_dependencies()
}

#[test]
fn cycles_include_the_chain_and_take_precedence_over_order_errors() {
    let cycle = validate_configs(&[
        ("a", "Alpha", "['Beta']"),
        ("b", "Beta", "['c']"),
        ("c", "Gamma", "['A']"),
    ]);
    assert!(
        matches!(cycle, Err(VfsError::CircularDependency(chain)) if chain == "Alpha -> Beta -> Gamma -> Alpha")
    );
    assert!(
        matches!(validate_configs(&[("a","Alpha","['a']")]), Err(VfsError::CircularDependency(chain)) if chain == "Alpha -> Alpha")
    );
}

#[test]
fn dependency_ids_include_folders_and_manifest_names() {
    validate_configs(&[
        ("a", "Alpha", "[]"),
        ("b", "Beta", "['ALPHA']"),
        ("c", "Gamma", "['a', 'Beta']"),
    ])
    .unwrap();
    for duplicate in ["alpha", "A"] {
        assert!(
            matches!(validate_configs(&[("a","Alpha","[]"), ("b",duplicate,"[]")]), Err(VfsError::DuplicateModId(id)) if id == duplicate)
        );
    }
    assert!(
        matches!(validate_configs(&[("a","Alpha","['absent']")]), Err(VfsError::MissingDependency { mod_name, dependency }) if mod_name == "Alpha" && dependency == "absent")
    );
    assert!(matches!(
        validate_configs(&[("a", "Alpha", "[{name = 42}]")]),
        Err(VfsError::ManifestParse { .. })
    ));
}

#[test]
fn malformed_load_orders_are_diagnostic_even_for_disabled_entries() {
    let mut source = MemorySource::new("mods");
    for (config, reason) in [
        ("mods = [", "line"),
        ("mods = 'a'", "array"),
        ("mods = ['a', 42]", "mods[1]"),
        ("mods = [{name = 'a', enabled = 'yes'}]", "enabled"),
        ("mods = [{enabled = false}]", "name"),
        ("mods = ['a', 'A']", "duplicates"),
        ("mods = []\norder = []", "multiple"),
        ("mods = ['   ']", "invalid mod folder"),
        ("mods = ['C:x']", "invalid mod folder"),
        ("mods = ['..\\escape']", "invalid mod folder"),
    ] {
        source.insert("load_order.toml", config).unwrap();
        let error = LoadOrder::from_toml_str(&read_config(&source, "load_order.toml")).unwrap_err();
        assert!(error.to_string().contains(reason), "{config}: {error}");
    }
}
