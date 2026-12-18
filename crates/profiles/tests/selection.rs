use rera21_profiles::{
    Catalog, CatalogError, Profile, SelectError,
    classic::{Economy, RA2, YURI, builtins},
};

#[test]
fn classic_profiles_resolve_their_own_files_and_rules() {
    let games = builtins();
    let base = games.resolve("ra2").unwrap().module;
    let expansion = games.resolve("yuri").unwrap().module;
    assert_eq!(
        (base.rules, base.art, base.ai),
        ("rules.ini", "art.ini", "ai.ini")
    );
    assert_eq!(
        (expansion.rules, expansion.art, expansion.ai),
        ("rulesmd.ini", "artmd.ini", "aimd.ini")
    );
    assert_eq!(base.economy, Economy::Classic);
    assert_eq!(expansion.economy, Economy::StockResources);
    assert_eq!(base.theaters.len(), 3);
    assert_eq!(expansion.theaters.len(), 6);
    for ext in ["MPR", "map"] {
        assert!(base.supports_extension(ext) && expansion.supports_extension(ext));
    }
    assert!(!base.supports_extension("yrm"));
    assert!(expansion.supports_extension("YrM"));
    assert!(!expansion.supports_extension("foo.map"));
    assert_eq!(base.theater_ini("sNow"), Some("snow.ini"));
    assert_eq!(expansion.theater_ini("snow"), Some("snowmd.ini"));
    assert_eq!(base.theater_ini("lunar"), None);
    assert_eq!(expansion.theater_ini("LUNAR"), Some("lunarmd.ini"));
    assert_eq!(expansion.theater_ini("NewUrban"), Some("urbannmd.ini"));
    assert_eq!(
        base.required_local_archives,
        ["language.mix", "ra2.mix", "multi.mix"]
    );
    assert_eq!(
        expansion.required_local_archives,
        ["langmd.mix", "ra2md.mix", "multimd.mix"]
    );
    assert!(base.prefer_local_archives.is_empty());
    assert_eq!(
        expansion.prefer_local_archives,
        ["expandmd01.mix", "localmd.mix", "loadmd.mix"]
    );
}

#[test]
fn unresolved_or_cancelled_selection_leaves_existing_resources_untouched() {
    let games = builtins();
    let mut current = games
        .select("yuri", |p| Ok::<_, ()>(p.module.rules))
        .unwrap();
    let failed = games.select::<&str, _>("ra2", |_| Err("cancelled"));
    assert_eq!(failed.unwrap_err(), SelectError::Prepare("cancelled"));
    let missing = games.select::<(), ()>("unknown", |_| panic!("unexpected resource load"));
    assert_eq!(missing.unwrap_err(), SelectError::UnknownProfile);
    assert_eq!(current.profile().id, "yuri");
    assert_eq!(*current.resources(), "rulesmd.ini");
    current = games
        .select("ra2", |p| Ok::<_, ()>(p.module.rules))
        .unwrap();
    let (bound, resources) = current.into_parts();
    let next = games
        .select("yuri", |p| Ok::<_, ()>(p.module.rules))
        .unwrap();
    assert_eq!((bound.id, resources), ("ra2", "rules.ini"));
    assert_eq!(
        (next.profile().id, *next.resources()),
        ("yuri", "rulesmd.ini")
    );
}

#[test]
fn profile_identity_is_canonical_and_never_resolved_by_position() {
    assert_eq!(
        Catalog::new(&[RA2, RA2]).unwrap_err(),
        CatalogError::DuplicateId
    );
    for value in ["", "Capital", "1", "a/b", "../a", "a b", "a\0"] {
        let malformed = Profile { id: value, ..YURI };
        assert_eq!(
            Catalog::new(&[malformed]).unwrap_err(),
            CatalogError::InvalidProfile
        );
    }
    assert_eq!(
        Catalog::new(&[Profile { revision: 0, ..RA2 }]).unwrap_err(),
        CatalogError::InvalidProfile
    );
    let reversed = Catalog::new(&[YURI, RA2]).unwrap();
    assert_eq!(reversed.resolve("ra2"), Some(&RA2));
    assert!(reversed.resolve("RA2").is_none());
}
