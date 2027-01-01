use super::*;

#[test]
fn lan_direct_join_uses_shell_text_input_and_discovered_rooms_keep_their_address() {
    use crate::lan::{Action, Server, View};
    let assets = tempfile::tempdir().unwrap();
    let root = assets.path();
    let lib = open_yuri_lib(root);
    let mut cfg = base_cfg(root);
    let mut menu = Menu::new(&lib, &cfg);
    for _ in 0..2 {
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
    }
    assert_eq!(menu.page(), "lan");
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Browse))
    ));
    assert!(menu.player_name_area().is_some());
    assert!(!menu.row_enabled(1, &cfg));
    menu.input_player_name("10.0.0.1");
    menu.key("Ctrl+KeyA", &mut cfg);
    menu.input_player_name("[fd00::2]:32121");
    menu.key("Tab", &mut cfg);
    menu.input_player_name(&"甲".repeat(22));
    assert!(!menu.key("Enter", &mut cfg));
    assert!(menu.take_action().is_none());
    assert!(menu.error.is_some());
    menu.key("Ctrl+KeyA", &mut cfg);
    menu.input_player_name(" 指挥官 ");
    menu.draw(&mut Canvas::new(), &cfg, (0, 0));
    assert!(!menu.key("Enter", &mut cfg));
    assert!(
        matches!(menu.take_action(), Some(MenuAction::Lan(Action::Join(address,password)))
        if address == "[fd00::2]:32121" && password == " 指挥官 ")
    );
    menu.update_lan(
        View {
            servers: vec![Server {
                address: "192.168.1.7:32121".into(),
                name: "host".into(),
                map: "xmp29u2.map".into(),
                players: 1,
                capacity: 2,
            }],
            status: "Connection refused".into(),
            ..Default::default()
        },
        &mut cfg,
    );
    menu.set_capture_time(Instant::now());
    click_logic(&mut menu, &mut cfg, &lib, 80, 160);
    assert!(menu.take_action().is_none());
    click_logic(&mut menu, &mut cfg, &lib, 80, 160);
    assert!(
        matches!(menu.take_action(), Some(MenuAction::Lan(Action::Join(address,_)))
        if address == "192.168.1.7:32121")
    );
    assert!(!menu.key("Escape", &mut cfg));
    assert_eq!(menu.page(), "multiplayer");
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Close))
    ));
}

fn lan_room(cfg: &Config, local: usize, ready: bool) -> crate::lan::View {
    use crate::lan::{Player, Room, View};
    let mut setup = cfg.setup.clone();
    setup.lan_humans = 3;
    setup.rows[1].cpu = 0;
    View {
        room: Some(Room {
            local,
            players: vec![
                Player {
                    row: 0,
                    name: "Host".into(),
                    ready: true,
                },
                Player {
                    row: 1,
                    name: "Guest".into(),
                    ready,
                },
            ],
            map: cfg.map.clone(),
            setup,
            speed: cfg.speed,
            address: "192.168.1.32:32121 [fd00::1]:32121".into(),
            capacity: 2,
        }),
        ..Default::default()
    }
}

#[test]
fn lan_address_presses_do_not_edit_seats_or_survive_replacing_the_target() {
    let assets = tempfile::tempdir().unwrap();
    let lib = open_yuri_lib(assets.path());
    for local in [0, 1] {
        let mut cfg = base_cfg(assets.path());
        let mut menu = Menu::new(&lib, &cfg);
        menu.update_lan(lan_room(&cfg, local, true), &mut cfg);
        let snapshot = cfg.clone();
        let (x, y) = phys_of_logic(322, 445);
        assert!(!menu.pointer("down", x, y, &mut cfg, &lib));
        assert!(menu.setup_press.is_none());
        let mut next = lan_room(&cfg, local, true);
        next.room.as_mut().unwrap().address = "10.1.1.1:32121".into();
        menu.update_lan(next, &mut cfg);
        assert!(!menu.pointer("up", x, y, &mut cfg, &lib));
        assert!(menu.take_action().is_none());
        assert_eq!(cfg, snapshot);
        assert!(menu.row_enabled(1, &cfg));
    }
}

#[test]
fn lan_host_browses_authored_maps_before_editing_the_room_recipe() {
    use crate::lan::Action;
    use rera21_profiles::seats::RandomMap;
    for profile in ["ra2", "yuri"] {
        let assets = tempfile::tempdir().unwrap();
        let root = assets.path();
        let authored = crate::config::default_map_for_profile(profile);
        write_bytes(
            &root.join(authored.to_ascii_lowercase()),
            format!("{}[Waypoints]\n0=10\n1=20\n", map_skirmish("Arena")).as_bytes(),
        );
        let lib = if profile == "ra2" {
            write_ra2_base(root);
            Library::open(&[root.to_path_buf()], profile).unwrap()
        } else {
            open_yuri_lib(root)
        };
        let mut cfg = base_cfg(root);
        cfg.profile = profile.into();
        cfg.map = authored.into();
        let mut menu = Menu::new(&lib, &cfg);
        let mut view = lan_room(&cfg, 0, true);
        let room = view.room.as_mut().unwrap();
        let recipe = RandomMap {
            snow: true,
            woods: 2,
            ..RandomMap::new(3, 23)
        }
        .name();
        room.map.clone_from(&recipe);
        room.capacity = 3;
        menu.update_lan(view, &mut cfg);
        let saved = cfg.clone();
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert_eq!(menu.page(), "maps");
        assert!(!menu.maps.is_random());
        assert!(menu.maps.name(true).eq_ignore_ascii_case(authored));
        assert_eq!(menu.maps.name(false), recipe);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
        assert!(menu.maps.is_random());
        assert_eq!(menu.maps.name(true), recipe);
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
        assert_eq!(cfg, saved);
        assert!(menu.take_action().is_none());
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
        assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
        assert_eq!(menu.page(), "setup");
        assert!(cfg.map.eq_ignore_ascii_case(authored));
        assert_eq!(cfg.setup.lan_humans, saved.setup.lan_humans);
        assert!(matches!(
            menu.take_action(),
            Some(MenuAction::Lan(Action::Configure))
        ));
    }
}

#[test]
fn lan_room_preserves_human_slots_and_solo_preferences() {
    use crate::lan::Action;
    let assets = tempfile::tempdir().unwrap();
    let root = assets.path();
    write_bytes(
        &root.join("xmp29u2.map"),
        format!("{}[Waypoints]\n0=10\n1=20\n", map_skirmish("XMP")).as_bytes(),
    );
    let lib = open_yuri_lib(root);
    let mut cfg = base_cfg(root);
    let original = cfg.clone();
    let mut menu = Menu::new(&lib, &cfg);
    for row in [1, 0, 0] {
        assert!(!click_rail(&mut menu, &mut cfg, &lib, row));
    }
    assert!(
        matches!(menu.take_action(), Some(MenuAction::Lan(Action::Host(password))) if password.is_empty())
    );
    assert_eq!(cfg.setup.lan_humans, 1);
    menu.update_lan(lan_room(&cfg, 0, false), &mut cfg);
    assert_eq!(menu.page(), "setup");
    assert!(!menu.row_enabled(1, &cfg));
    click_logic(&mut menu, &mut cfg, &lib, 138, 89);
    assert!(
        menu.dropdown().is_none(),
        "host cannot turn a guest into a CPU"
    );
    click_logic(&mut menu, &mut cfg, &lib, 78, 292);
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Configure))
    ));
    assert!(menu.take_skirmish().is_none());
    menu.update_lan(lan_room(&cfg, 0, true), &mut cfg);
    assert!(!menu.key("Enter", &mut cfg));
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Start))
    ));
    assert!(!click_rail(&mut menu, &mut cfg, &lib, 2));
    assert_eq!(menu.page(), "maps");
    let large = rera21_profiles::seats::RandomMap::new(160, 23).name();
    assert!(menu.maps.apply_name(&large, false));
    assert!(!click_rail(&mut menu, &mut cfg, &lib, 0));
    assert_eq!(menu.page(), "setup");
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Configure))
    ));
    assert_eq!(menu.lan_capacity(), 160);
    assert_eq!(cfg.setup.rows.len(), menu.lan_capacity());
    assert_eq!(cfg.setup.rows[1].cpu, 0);
    let mut view = lan_room(&cfg, 0, false);
    let room = view.room.as_mut().unwrap();
    room.capacity = 160;
    menu.update_lan(view.clone(), &mut cfg);
    assert!(!click_rail(&mut menu, &mut cfg, &lib, 3));
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Coop))
    ));
    let room = view.room.as_mut().unwrap();
    room.players.extend((2..12).map(|row| crate::lan::Player {
        row,
        name: format!("Guest {row}"),
        ready: true,
    }));
    room.setup.lan_humans = 0xfff;
    for (index, seat) in room.setup.rows.iter_mut().enumerate() {
        seat.team = if index < 12 { 1 } else { 2 };
        seat.cpu = if index < 12 { 0 } else { 2 };
        seat.color = crate::seat_color::RANDOM_COLOR;
    }
    menu.update_lan(view, &mut cfg);
    assert_eq!(
        cfg.setup.rows.iter().filter(|seat| seat.cpu > 0).count(),
        148
    );
    for key in ["Digit1", "Digit6", "Digit0", "Enter"] {
        assert!(!menu.key(key, &mut cfg));
    }
    menu.draw(&mut Canvas::new(), &cfg, (0, 0));
    click_logic(&mut menu, &mut cfg, &lib, 139, 245);
    assert_eq!(menu.panel.open.unwrap().row, 159);
    assert!(!menu.key("Escape", &mut cfg));
    assert!(menu.take_skirmish().is_none());
    assert!(!click_rail(&mut menu, &mut cfg, &lib, 8));
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Leave))
    ));
    assert_eq!(cfg, original);
    assert!(menu.maps.name(false).eq_ignore_ascii_case(&original.map));
    assert_eq!(menu.page(), "lan");
}

#[test]
fn lan_guest_edits_only_their_seat_and_can_unready() {
    use crate::lan::{Action, View};
    let assets = tempfile::tempdir().unwrap();
    let root = assets.path();
    let lib = open_yuri_lib(root);
    let mut cfg = base_cfg(root);
    let original = cfg.clone();
    let mut menu = Menu::new(&lib, &cfg);
    for row in [1, 0] {
        assert!(!click_rail(&mut menu, &mut cfg, &lib, row));
    }
    menu.update_lan(lan_room(&cfg, 1, false), &mut cfg);
    assert!(!menu.row_enabled(2, &cfg));
    let snapshot = cfg.clone();
    click_logic(&mut menu, &mut cfg, &lib, 380, 65);
    assert!(menu.dropdown().is_none());
    click_logic(&mut menu, &mut cfg, &lib, 78, 292);
    click_logic(&mut menu, &mut cfg, &lib, 408, 298);
    assert_eq!(cfg, snapshot);
    click_logic(&mut menu, &mut cfg, &lib, 560, 92);
    assert!(menu.dropdown().is_some());
    for key in ["Tab", "Enter"] {
        assert!(!menu.key(key, &mut cfg));
        assert!(menu.take_action().is_none());
    }
    assert!(menu.dropdown().is_none());
    click_logic(&mut menu, &mut cfg, &lib, 560, 92);
    click_logic(&mut menu, &mut cfg, &lib, 560, 134);
    assert!(
        matches!(menu.take_action(), Some(MenuAction::Lan(Action::ChangeSeat(seat))) if seat.team == 1)
    );
    assert!(!click_rail(&mut menu, &mut cfg, &lib, 1));
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Ready(true)))
    ));
    menu.update_lan(lan_room(&cfg, 1, true), &mut cfg);
    menu.draw(&mut Canvas::new(), &cfg, (0, 0));
    click_logic(&mut menu, &mut cfg, &lib, 560, 92);
    assert!(menu.dropdown().is_none());
    assert!(!menu.key("Enter", &mut cfg));
    assert!(matches!(
        menu.take_action(),
        Some(MenuAction::Lan(Action::Ready(false)))
    ));
    menu.update_lan(
        View {
            status: "Disconnected".into(),
            ..Default::default()
        },
        &mut cfg,
    );
    assert_eq!(menu.page(), "lan");
    assert_eq!(cfg, original);

    menu.update_lan(lan_room(&cfg, 1, true), &mut cfg);
    assert_eq!(menu.take_solo_config(), Some(original));
    assert!(menu.panel.room.is_none());
    assert_eq!(menu.page(), "main");
    assert!(menu.take_action().is_none());
}
