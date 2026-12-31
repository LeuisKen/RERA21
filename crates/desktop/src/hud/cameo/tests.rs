use super::*;
use rera21_match::battle::Current;

fn card(type_id: &str, tab: u8, unlocked: bool) -> Card {
    Card {
        type_id: type_id.into(),
        kind: 1,
        tab,
        cost: 100,
        ticks: 10,
        w: 1,
        h: 1,
        unlocked,
        enabled: unlocked,
        water_bound: false,
        adjacent: 1,
    }
}

fn head(type_id: &str, remaining: u32, total: u32, ready: bool) -> Current {
    Current {
        type_id: type_id.into(),
        remaining,
        total,
        ready,
        w: 1,
        h: 1,
        water_bound: false,
        adjacent: 1,
    }
}

#[test]
fn unassigned_planning_side_sorts_after_the_players_faction() {
    let rules =
        Ini::parse(b"[LOCAL]\nAIBasePlanningSide=1\nTechLevel=5\n[OTHER]\nTechLevel=1\n").unwrap();
    let csf = HashMap::new();
    let cards = [card("OTHER", 0, true), card("LOCAL", 0, true)];
    let items = collect_catalog_items(&cards, 0, &[], None, |c| {
        sort_key_for_card(c, &resolve_cameo_rules_meta(&rules, &csf, &c.type_id), 1)
    });
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].type_id, "LOCAL");
}

#[test]
fn explicit_aircraft_flag_beats_production_lane() {
    let rules = Ini::parse(b"[AircraftTypes]\n0=JET\n1=AIR\n[JET]\nConsideredAircraft=no\n[VehicleTypes]\n0=HOVER\n[HOVER]\nConsideredAircraft=yes\n").unwrap();
    let csf = HashMap::new();
    for (name, tab, expected) in [
        ("JET", TAB_AIRCRAFT, false),
        ("AIR", TAB_AIRCRAFT, true),
        ("HOVER", TAB_VEHICLE, true),
    ] {
        let meta = resolve_cameo_rules_meta(&rules, &csf, name);
        let mut item = card(name, tab, true);
        item.kind = KIND_VEHICLE;
        assert_eq!(sort_key_for_card(&item, &meta, 0).aircraft, expected);
    }
}

#[test]
fn exact_production_stage_opens_the_next_clock_frame() {
    for (left, expected) in [(486, 1), (478, 1), (477, 2), (243, 28), (9, 54)] {
        assert_eq!(cameo_clock_frame(left, 486, 55), expected);
    }
}

#[test]
fn catalog_sort_puts_land_before_aircraft_on_vehicle_panel() {
    // Catalog lists air first; vehicle panel must still show land before air.
    let catalog = vec![
        card("ORCA", TAB_AIRCRAFT, true),
        card("DEST", TAB_VEHICLE, true),
        card("MTNK", TAB_VEHICLE, true),
        card("HTNK", TAB_VEHICLE, false), // locked idle → hidden
    ];
    let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, fallback_sort_key);
    let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
    assert_eq!(ids, ["DEST", "MTNK", "ORCA"]);
}

#[test]
fn fallback_keeps_catalog_index_not_type_id_letters() {
    // Without rules/CSF, equal keys must not reorder by "DEST" < "MTNK".
    let catalog = vec![
        card("MTNK", TAB_VEHICLE, true),
        card("DEST", TAB_VEHICLE, true),
        card("APOC", TAB_VEHICLE, false),
    ];
    let queues = [QueueView {
        tab: TAB_VEHICLE,
        head: head("DEST", 4, 10, false),
        paused: true,
        items: vec!["DEST".into()],
    }];
    let items = collect_catalog_items(&catalog, TAB_VEHICLE, &queues, None, fallback_sort_key);
    let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
    assert_eq!(ids, ["MTNK", "DEST"]);
}

#[test]
fn catalog_sort_uses_side_mobility_tech_cost_and_name() {
    // Air listed first; naval / foreign / higher tech must not win by catalog index.
    let mut allied_tank = card("MTNK", TAB_VEHICLE, true);
    allied_tank.cost = 700;
    let mut destroyer = card("DEST", TAB_VEHICLE, true);
    destroyer.cost = 1000;
    let mut orca = card("ORCA", TAB_AIRCRAFT, true);
    orca.cost = 1000;
    let mut soviet = card("HTNK", TAB_VEHICLE, true);
    soviet.cost = 800;
    let catalog = vec![
        orca.clone(),
        destroyer.clone(),
        soviet.clone(),
        allied_tank.clone(),
    ];

    let rules = Ini::parse(
        b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nName=Grizzly Tank\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nName=Destroyer\n\
              [ORCA]\nAIBasePlanningSide=0\nTechLevel=3\nName=Harrier\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nName=Rhino Tank\n",
    )
    .unwrap();
    let csf = HashMap::new();
    let mut cache = HashMap::new();
    ensure_cameo_rules_meta(&mut cache, &rules, &csf, &catalog);
    let player_side = 0u8;
    let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, |c| {
        let meta = cache
            .get(&normalize_type_id(&c.type_id))
            .cloned()
            .unwrap_or_else(|| resolve_cameo_rules_meta(&rules, &csf, &c.type_id));
        sort_key_for_card(c, &meta, player_side)
    });
    let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
    // Own side first: MTNK (ground) → ORCA (air) → DEST (naval); HTNK foreign last.
    assert_eq!(ids, ["MTNK", "ORCA", "DEST", "HTNK"]);

    // Same side/mobility: lower TechLevel, then cost, then UTF-16 name.
    let mut cheap = card("FV", TAB_VEHICLE, true);
    cheap.cost = 600;
    let mut pricey = card("SREF", TAB_VEHICLE, true);
    pricey.cost = 1200;
    let catalog2 = vec![pricey.clone(), cheap.clone()];
    let rules2 = Ini::parse(
        b"[FV]\nAIBasePlanningSide=0\nTechLevel=2\nName=IFV\n\
              [SREF]\nAIBasePlanningSide=0\nTechLevel=2\nName=Prism Tank\n",
    )
    .unwrap();
    let mut cache2 = HashMap::new();
    ensure_cameo_rules_meta(&mut cache2, &rules2, &csf, &catalog2);
    let items2 = collect_catalog_items(&catalog2, TAB_VEHICLE, &[], None, |c| {
        sort_key_for_card(c, cache2.get(&normalize_type_id(&c.type_id)).unwrap(), 0)
    });
    assert_eq!(
        items2
            .iter()
            .map(|c| c.type_id.as_str())
            .collect::<Vec<_>>(),
        ["FV", "SREF"]
    );

    assert_eq!(
        build_cameo_title("Grizzly Tank", 700, true, false, "READY"),
        "Grizzly Tank\n$700"
    );
    assert!(!build_cameo_title("Grizzly Tank", 700, true, true, "READY").contains("MTNK"));
}

#[test]
fn csf_uiname_resolves_for_sort_and_hover_not_internal_id() {
    let mut mtnk = card("MTNK", TAB_VEHICLE, true);
    mtnk.cost = 700;
    let mut dest = card("DEST", TAB_VEHICLE, true);
    dest.cost = 1000;
    let catalog = vec![dest.clone(), mtnk.clone()];
    let rules = Ini::parse(
        b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nUIName=Name:MTNK\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nUIName=Name:DEST\n",
    )
    .unwrap();
    let mut csf = HashMap::new();
    csf.insert("name:mtnk".into(), "灰熊坦克".into());
    csf.insert("name:dest".into(), "驱逐舰".into());
    let mut cache = HashMap::new();
    ensure_cameo_rules_meta(&mut cache, &rules, &csf, &catalog);
    let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, |c| {
        sort_key_for_card(c, cache.get(&normalize_type_id(&c.type_id)).unwrap(), 0)
    });
    assert_eq!(
        items.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
        ["MTNK", "DEST"]
    );
    assert_eq!(cache.get("MTNK").map(|m| m.name.as_str()), Some("灰熊坦克"));
    assert_eq!(
        build_cameo_title(&cache["MTNK"].name, 700, true, false, "READY"),
        "灰熊坦克\n$700"
    );
    assert!(!build_cameo_title(&cache["MTNK"].name, 700, true, false, "READY").contains("MTNK"));
}

#[test]
fn new_options_follow_insertion_across_tabs_and_ignore_busy_or_retained_cards() {
    let prior = [card("A", TAB_VEHICLE, true), card("B", TAB_AIRCRAFT, false)];
    let mut next = prior.clone();
    next[0].enabled = !next[0].enabled;
    assert!(!new_construction_options(&prior, &[], None, &next));
    next[1].unlocked = true;
    assert!(new_construction_options(&prior, &[], None, &next));
    assert!(!new_construction_options(&next, &[], None, &prior));
    let held = [QueueView {
        tab: TAB_AIRCRAFT,
        head: head("B", 4, 20, false),
        paused: true,
        items: vec!["B".into()],
    }];
    assert!(!new_construction_options(&prior, &held, None, &next));
    assert!(new_construction_options(
        &prior,
        &[],
        None,
        &[card("C", TAB_VEHICLE, true)]
    ));
    assert!(!new_construction_options(&next, &[], None, &next));
}

#[test]
fn catalog_keeps_locked_queued_and_matches_aircraft_queue() {
    let catalog = vec![
        card("ORCA", TAB_AIRCRAFT, false),
        card("MTNK", TAB_VEHICLE, true),
    ];
    let queues = [QueueView {
        tab: TAB_AIRCRAFT,
        head: head("ORCA", 4, 20, false),
        paused: true,
        items: vec!["ORCA".into(), "ORCA".into()],
    }];
    let items = collect_catalog_items(&catalog, TAB_VEHICLE, &queues, None, fallback_sort_key);
    assert_eq!(items.len(), 2);
    assert!(same_type_id(&items[0].type_id, "MTNK"));
    assert!(same_type_id(&items[1].type_id, "ORCA"));

    let orca = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "orca");
    assert!(orca.is_head);
    assert!(orca.paused);
    assert_eq!(orca.queued_count, 2);
    assert!(show_cameo_quantity(orca.queued_count, orca.is_head));

    let mtnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "MTNK");
    assert!(!mtnk.is_head);
    assert_eq!(mtnk.queued_count, 0);
}

#[test]
fn multi_queue_land_naval_pause_and_quantity_isolated() {
    let queues = [
        QueueView {
            tab: TAB_VEHICLE,
            head: head("MTNK", 3, 10, false),
            paused: false,
            items: vec!["MTNK".into(), "MTNK".into(), "HTNK".into()],
        },
        QueueView {
            tab: TAB_VEHICLE,
            head: head("DEST", 7, 14, false),
            paused: true,
            items: vec!["DEST".into(), "DLPH".into()],
        },
    ];
    let mtnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "MTNK");
    let dest = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "DEST");
    let htnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "HTNK");
    assert!(mtnk.is_head && !mtnk.paused && mtnk.queued_count == 2);
    assert!(dest.is_head && dest.paused && dest.queued_count == 1);
    assert!(!htnk.is_head && htnk.queued_count == 1);
    let waiting = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "dlph");
    assert_eq!(waiting.queued_count, 1);
    assert!(!waiting.paused && waiting.head.is_none());
    let idle = cameo_queue_overlay(&[], dest.head, TAB_VEHICLE, "MTNK");
    assert!(idle.head.is_none() && !idle.is_head);
    assert!(!show_cameo_quantity(1, true));
    assert!(show_cameo_quantity(1, false));
}

#[test]
fn busy_unlocked_title_keeps_cost_not_locked_mark() {
    // Factory busy / unfunded clears `enabled` while tech gate stays unlocked.
    assert_eq!(
        build_cameo_title("灰熊坦克", 700, true, false, "就绪"),
        "灰熊坦克\n$700"
    );
    assert!(!build_cameo_title("灰熊坦克", 700, true, false, "就绪").contains("未解锁"));
    assert_eq!(
        build_cameo_title("建造场", 0, false, false, "就绪"),
        "建造场 未解锁"
    );
    assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("就绪"));
    assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains('\n'));
}

#[test]
fn uiname_beats_plaintext_name_then_csf_fallback() {
    let rules = Ini::parse(
        b"[MTNK]\nUIName=Name:MTNK\nName=Grizzly Tank\n\
              [DEST]\nName=Destroyer\n\
              [ORCA]\nUIName=Harrier Plain\nName=Harrier\n",
    )
    .unwrap();
    let mut csf = HashMap::new();
    csf.insert("name:mtnk".into(), "灰熊坦克".into());
    assert_eq!(
        techno_display_name(Some(&rules), Some(&csf), "MTNK"),
        "灰熊坦克"
    );
    assert_eq!(
        techno_display_name(Some(&rules), Some(&csf), "DEST"),
        "Destroyer"
    );
    assert_eq!(
        techno_display_name(Some(&rules), Some(&csf), "ORCA"),
        "Harrier Plain"
    );
}

#[test]
fn cameo_labels_validate_each_field_before_plaintext_or_csf_lookup() {
    let mut bytes = b";\xff\n[A]\nUIName=\xd6\xd0\xce\xc4\n".to_vec();
    bytes.extend_from_slice("Name=雪山\n[B]\nUIName=\u{3000}$Name:战车\u{3000}\n".as_bytes());
    bytes.extend_from_slice(b"[C]\nUIName=none\nName=\xd6\xd0\xce\xc4\n");
    let rules = Ini::parse(&bytes).unwrap();
    let csf = HashMap::from([
        ("name:战车".to_owned(), "Tank".to_owned()),
        ("name:c".to_owned(), "Fallback".to_owned()),
    ]);
    let label = |id| techno_display_name(Some(&rules), Some(&csf), id);
    assert_eq!(label("A"), "雪山");
    assert_eq!(label("B"), "Tank");
    assert_eq!(label("C"), "Fallback");
}

#[test]
fn hold_offset_top_left_with_quantity() {
    let (ox, oy) = status_label_offset(60, 48, 32, 10, None);
    assert_eq!((ox, oy), ((60 - 32) / 2, 1));
    let count_x = quantity_label_offset(60, 12).0;
    let (ox_q, oy_q) = status_label_offset(60, 48, 32, 10, Some(count_x));
    // Paused + quantity: HOLD top-left; quantity uses the top-right band.
    assert_eq!((ox_q, oy_q), (2, 1));
    // A long localized word occupies its own row below the count.
    assert_eq!(status_label_offset(60, 48, 50, 10, Some(count_x)), (5, 13));

    assert_eq!(quantity_label_offset(60, 6), (54, 1));
    assert_eq!(quantity_label_offset(60, 12), (48, 1));
    assert_eq!(quantity_label_offset(10, 20), (0, 1));
}

#[test]
fn dual_column_page_reaches_last_odd_card() {
    // 5 cards / 4 slots: floor-align would stick at 0 and hide index 4.
    assert_eq!(cameo_page_max_offset(5, 4, 2), 2);
    assert_eq!(clamp_cameo_page_offset(2, 5, 4, 2), 2);
    assert_eq!(clamp_cameo_page_offset(4, 5, 4, 2), 2);
    assert_eq!(cameo_page_max_offset(4, 4, 2), 0);
    assert_eq!(cameo_page_max_offset(7, 4, 2), 4);
    assert_eq!(cameo_page_max_offset(6, 4, 2), 2);
    // Mixed support(3) + production(2) = 5 with 4 slots.
    assert_eq!(cameo_page_max_offset(3 + 2, 4, 2), 2);
}

#[test]
fn ready_and_hold_titles_mark_pause_without_cost_on_support() {
    assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("就绪"));
    assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("$700"));
    assert_eq!(
        build_cameo_title("灰熊坦克", 700, true, true, "就绪"),
        "灰熊坦克 就绪\n$700"
    );
    let hold = SupportView {
        key: "Nuke".into(),
        kind: "nuke",
        icon: "nukeicon".into(),
        remaining: 45,
        total: 150,
        ready: false,
        paused: true,
    };
    assert_eq!(
        support_cameo_title(None, None, &hold, "READY", "HOLD"),
        "Nuke\nHOLD 0:03"
    );
    let ready = SupportView {
        key: "ParaDrop".into(),
        kind: "paradrop",
        icon: "paraicon".into(),
        remaining: 0,
        total: 150,
        ready: true,
        paused: false,
    };
    assert_eq!(
        support_cameo_title(None, None, &ready, "READY", "HOLD"),
        "ParaDrop\nREADY"
    );
    assert!(!show_cameo_quantity(1, true));
    assert!(show_cameo_quantity(2, true));
}

#[test]
fn clock_frame_and_support_hover_titles() {
    assert_eq!(cameo_clock_frame(10, 10, 8), 1);
    assert_eq!(cameo_clock_frame(5, 10, 8), 4);
    assert_eq!(cameo_clock_frame(0, 10, 8), 7);
    assert_eq!(cameo_clock_frame(0, 0, 8), 0);

    assert_eq!(format_support_timer(0), "0:00");
    assert_eq!(format_support_timer(1), "0:01");
    assert_eq!(format_support_timer(15), "0:01");
    assert_eq!(format_support_timer(16), "0:02");
    assert_eq!(format_support_timer(15 * 65), "1:05");

    let ready = SupportView {
        key: "ParaDrop".into(),
        kind: "paradrop",
        icon: "paraicon".into(),
        remaining: 0,
        total: 150,
        ready: true,
        paused: false,
    };
    assert_eq!(
        support_cameo_title(None, None, &ready, "就绪", "暂停"),
        "ParaDrop\n就绪"
    );

    let hold = SupportView {
        key: "Nuke".into(),
        kind: "nuke",
        icon: "nukeicon".into(),
        remaining: 45,
        total: 150,
        ready: false,
        paused: true,
    };
    assert_eq!(
        support_cameo_title(None, None, &hold, "就绪", "暂停"),
        "Nuke\n暂停 0:03"
    );

    let charge = SupportView {
        key: "IronCurtain".into(),
        kind: "iron",
        icon: "ironicon".into(),
        remaining: 30,
        total: 150,
        ready: false,
        paused: false,
    };
    assert_eq!(
        support_cameo_title(None, None, &charge, "READY", "HOLD"),
        "IronCurtain\n0:02"
    );
    assert_eq!(cameo_status_word(None, "TXT_READY", "READY"), "READY");
    let mut csf = HashMap::new();
    csf.insert("txt_ready".into(), "就绪".into());
    csf.insert("txt_hold".into(), String::new());
    assert_eq!(cameo_status_word(Some(&csf), "TXT_READY", "READY"), "就绪");
    assert_eq!(cameo_status_word(Some(&csf), "TXT_HOLD", "HOLD"), "HOLD");
}

#[test]
fn alternate_cameo_uses_the_redirected_art_and_never_guesses_an_upgrade() {
    let art =
        Ini::parse(b"[Body]\nCameo=common\nAltCameo=trained.SHP\n[Basic]\nCameo=unit\n").unwrap();
    let rules = Ini::parse(b"[Mover]\nImage=Body\n").unwrap();
    assert_eq!(
        resolve_cameo_field(&art, &rules, "Mover", "AltCameo").as_deref(),
        Some("trained.shp")
    );
    assert_eq!(
        resolve_cameo_shp_name(&art, &rules, "Mover").as_deref(),
        Some("common.shp")
    );
    assert_eq!(resolve_cameo_field(&art, &rules, "Basic", "AltCameo"), None);
}

#[test]
fn cameo_name_prefers_art_cameo_field() {
    let art = Ini::parse(b"[GAPOWR]\nCameo=gapowricon\n[GAAIRC]\nCameo=gaaircicon\n").unwrap();
    let rules = Ini::parse(b"[GARADR]\nImage=GAAIRC\n").unwrap();
    assert_eq!(
        resolve_cameo_shp_name(&art, &rules, "GAPOWR").as_deref(),
        Some("gapowricon.shp")
    );
    assert_eq!(
        resolve_cameo_shp_name(&art, &rules, "GARADR").as_deref(),
        Some("gaaircicon.shp")
    );
}

#[test]
fn strip_keeps_survivors_when_costs_change_and_skips_stable_keys() {
    let mut cheap = card("MTNK", TAB_VEHICLE, true);
    cheap.cost = 500;
    let mut pricey = card("HTNK", TAB_VEHICLE, true);
    pricey.cost = 900;
    let catalog = vec![cheap.clone(), pricey.clone()];
    let mut strips = CameoStripOrder::default();
    let mut key_calls = 0u32;
    let first = reconcile_catalog_items(&mut strips, &catalog, TAB_VEHICLE, &[], None, |c| {
        key_calls += 1;
        fallback_sort_key(c)
    });
    assert_eq!(
        first.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
        ["MTNK", "HTNK"]
    );
    assert!(key_calls > 0);

    // Cost inversion would reorder a full sort; retained strip must not move.
    let mut strips_cost = strips.clone();
    let mut inverted = catalog.clone();
    inverted[0].cost = 2000;
    inverted[1].cost = 100;
    key_calls = 0;
    let stable =
        reconcile_catalog_items(&mut strips_cost, &inverted, TAB_VEHICLE, &[], None, |c| {
            key_calls += 1;
            fallback_sort_key(c)
        });
    assert_eq!(
        stable
            .iter()
            .map(|c| c.type_id.as_str())
            .collect::<Vec<_>>(),
        ["MTNK", "HTNK"]
    );
    assert_eq!(key_calls, 0, "stable membership must not rebuild sort keys");

    // Exact-tie newcomer inserts ahead of the older equal entry.
    let mut tied = card("APOC", TAB_VEHICLE, true);
    tied.cost = 500;
    let grown = vec![cheap.clone(), pricey.clone(), tied.clone()];
    let with_registry = |c: &Card| CameoSortKey {
        registry_index: grown.iter().position(|r| r.type_id == c.type_id).unwrap(),
        ..fallback_sort_key(c)
    };
    let after = reconcile_catalog_items(&mut strips, &grown, TAB_VEHICLE, &[], None, with_registry);
    assert_eq!(
        after.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
        ["APOC", "MTNK", "HTNK"]
    );

    // Prune middle survivor; remaining relative order stays.
    let remaining = [cheap, tied];
    let pruned = reconcile_catalog_items(
        &mut strips,
        &remaining,
        TAB_VEHICLE,
        &[],
        None,
        fallback_sort_key,
    );
    assert_eq!(
        pruned
            .iter()
            .map(|c| c.type_id.as_str())
            .collect::<Vec<_>>(),
        ["APOC", "MTNK"]
    );
}

#[test]
fn tied_cards_follow_registry_admission_even_if_the_catalog_is_alphabetical() {
    let rules = Ini::parse(b"[VehicleTypes]\n0=ZZ\n1=AA\n").unwrap();
    let csf = HashMap::new();
    let mut cards = [card("AA", TAB_VEHICLE, true), card("ZZ", TAB_VEHICLE, true)];
    let mut strips = CameoStripOrder::default();
    for _ in 0..2 {
        let order = reconcile_catalog_items(&mut strips, &cards, TAB_VEHICLE, &[], None, |c| {
            sort_key_for_card(c, &resolve_cameo_rules_meta(&rules, &csf, &c.type_id), 0)
        });
        assert_eq!(order[0].type_id, "AA");
        assert_eq!(order[1].type_id, "ZZ");
        cards.swap(0, 1);
    }
}

#[test]
fn tab_strips_stay_isolated_across_reconcile() {
    let mut strips = CameoStripOrder::default();
    let structures = vec![card("GAPOWR", TAB_STRUCTURES, true)];
    let vehicles = vec![
        card("ORCA", TAB_AIRCRAFT, true),
        card("MTNK", TAB_VEHICLE, true),
    ];
    let _ = reconcile_catalog_items(
        &mut strips,
        &structures,
        TAB_STRUCTURES,
        &[],
        None,
        fallback_sort_key,
    );
    let vehicle_items = reconcile_catalog_items(
        &mut strips,
        &vehicles,
        TAB_VEHICLE,
        &[],
        None,
        fallback_sort_key,
    );
    assert_eq!(
        vehicle_items
            .iter()
            .map(|c| c.type_id.as_str())
            .collect::<Vec<_>>(),
        ["MTNK", "ORCA"]
    );
    assert_eq!(strips.strip(TAB_STRUCTURES), &["GAPOWR".to_string()]);
    assert_eq!(
        strips.strip(TAB_VEHICLE),
        &["MTNK".to_string(), "ORCA".to_string()]
    );
}
