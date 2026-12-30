use super::*;

#[test]
fn storage_rounds_at_half_a_cell_without_overflow() {
    let actual = (0..=20).map(|n| bins(n, 20)).collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5
        ]
    );
    assert_eq!(bins(u32::MAX, u32::MAX), BINS);
    assert_eq!(bins(8, 0), 0);
}

#[test]
fn lower_row_uses_the_vehicle_border_and_pip_dimensions() {
    use super::super::{Crop, Image};
    let crop = |w: usize, shade: u8| Crop {
        img: Image::new(w, 4, [shade, 0, 0, 255].repeat(w * 4)),
        x: 0,
        y: 0,
    };
    let pips = Pips {
        vehicle_brd: Some(crop(36, 30)),
        resource: vec![crop(4, 10), crop(4, 20)]
            .into_iter()
            .map(Some)
            .collect(),
        ..Pips::default()
    };
    let mut c = Canvas::new();
    c.pixels.fill(0);
    pips.draw_row(&mut c, (60, 60), 5, std::iter::once(GREEN));
    let red = |x: usize, y: usize| c.pixels[4 * (y * c.w + x)];
    assert_eq!((red(41, 66), red(42, 65), red(42, 66)), (0, 0, 20));
    assert_eq!((red(45, 69), red(46, 66), red(61, 69)), (20, 10, 10));
    assert_eq!((red(62, 66), red(42, 70)), (0, 0));
}

#[test]
fn inherited_passenger_frames_follow_reopened_sections_in_boarding_order() {
    let mut rules =
        Ini::parse(b"[Tech]\nPip=Blue\n[Rider]\nPip=White\n[Guard]\nPip=red\n[Medic]\nPip=blue\n")
            .unwrap();
    let map =
        Ini::parse(b"[TECH]\nSight=10\n[rider]\nSight=10\n[Guard]\nPip=PersonWhite\n").unwrap();
    rules.merge(&map);
    let mut pips = Pips {
        mobile: Mobile::load(&rules),
        ..Pips::default()
    };
    pips.apply_passenger_map(&map);
    let riders = [
        ("Tech", 1, false),
        ("Rider", 1, false),
        ("Guard", 1, false),
        ("Medic", 1, false),
    ];
    assert!(pips.mobile.seats(riders.into_iter()).eq([7, 4, 9, BLUE]));
    assert!(
        pips.mobile
            .seats(riders.into_iter().rev())
            .eq([BLUE, 9, 4, 7])
    );
}

#[test]
fn taller_passenger_art_uses_the_same_sheet_origin_and_seat_stride() {
    use super::super::{Crop, Image};
    let tile = |x, y, w, h, red| Crop {
        img: Image::new(w, h, [red, 0, 0, 255].repeat(w * h)),
        x,
        y,
    };
    let pips = Pips {
        vehicle_brd: Some(tile(0, 0, 36, 4, 30)),
        resource: vec![tile(1, 4, 4, 4, 10), tile(0, 0, 6, 13, 20)]
            .into_iter()
            .map(Some)
            .collect(),
        ..Pips::default()
    };
    let mut c = Canvas::new();
    c.pixels.fill(0);
    pips.draw_row(&mut c, (60, 60), 2, std::iter::once(1));
    let red = |x: usize, y: usize| c.pixels[4 * (y * c.w + x)];
    assert_eq!((red(41, 61), red(41, 62), red(45, 66)), (0, 20, 20));
    assert_eq!((red(46, 66), red(46, 70), red(46, 75)), (10, 20, 0));
}

#[test]
fn occupant_style_is_independent_of_transport_color_and_respects_map_visibility() {
    let mut rules = Ini::parse(
        b"[InfantryTypes]\n0=GI\n1=Scout\n[GI]\nPip=White\nOccupyPip=PersonRed\n[Scout]\nPip=Blue\n[Private]\nShowOccupantPips=no\n",
    ).unwrap();
    let map = Ini::parse(
        b"[Public]\nShowOccupantPips=0\n[Private]\nShowOccupantPips=yes\n[GI]\nOccupyPip=PersonBlue\n",
    ).unwrap();
    rules.merge(&map);
    let mut pips = Pips {
        mobile: Mobile::load(&rules),
        ..Pips::default()
    };
    pips.apply_passenger_map(&map);
    assert_eq!(pips.mobile.style("gi").occupant, 11);
    assert_eq!(pips.mobile.style("scout").occupant, 9);
    assert_eq!(pips.mobile.style("scout").passenger, BLUE);
    assert!(!pips.mobile.style("private").hide_occupants);
    assert!(pips.mobile.style("PUBLIC").hide_occupants);
    assert!(!pips.mobile.style("other").hide_occupants);
}

#[test]
fn reopened_occupant_styles_use_name_indices_but_explicit_overrides_win() {
    let mut rules = Ini::parse(
        b"[Rifle]\nOccupyPip=PersonBlue\n[Conscript]\nOccupyPip=PersonRed\n[Recruit]\nOccupyPip=PersonPurple\n[Guard]\nOccupyPip=PersonRed\n[Guest]\nOccupyPip=PersonBlue\n",
    ).unwrap();
    let map = Ini::parse(
        b"[Rifle]\nSight=10\n[Conscript]\nSight=10\n[Recruit]\nSight=10\n[Guard]\nOccupyPip=PersonBlue\n",
    ).unwrap();
    rules.merge(&map);
    let mut pips = Pips {
        mobile: Mobile::load(&rules),
        ..Pips::default()
    };
    assert_eq!(pips.mobile.style("Rifle").occupant, 11);
    pips.apply_passenger_map(&map);
    assert_eq!(pips.mobile.style("Rifle").occupant, GREEN);
    assert_eq!(pips.mobile.style("Conscript").occupant, 12);
    assert_eq!(pips.mobile.style("Recruit").occupant, GREEN);
    assert_eq!(pips.mobile.style("Guard").occupant, 11);
    assert_eq!(pips.mobile.style("Guest").occupant, 11);
}

#[test]
fn silhouettes_follow_the_foundation_and_use_only_occupied_slots() {
    use super::super::{Crop, Image};
    let rules =
        Ini::parse(b"[Rifle]\nPip=Red\nOccupyPip=PersonGreen\n[Medic]\nOccupyPip=PersonWhite\n")
            .unwrap();
    use super::super::{PipLayout, ProfileId};
    let mut pips = Pips {
        mobile: Mobile::load(&rules),
        layout: PipLayout::for_profile(ProfileId::Yuri),
        sheet_w: 16,
        sheet_h: 16,
        building_sheet: (0..=12u8)
            .map(|index| {
                let (w, h) = if index == 6 { (7, 14) } else { (6, 13) };
                Some(Crop {
                    img: Image::new(w, h, [index, 0, 0, 255].repeat(w * h)),
                    x: 5,
                    y: 1,
                })
            })
            .collect(),
        ..Pips::default()
    };
    let mut canvas = Canvas::new();
    canvas.pixels.fill(0);
    let left = super::super::roof_corners((376, 375), 2, 2, 0).3;
    pips.draw_occupants(&mut canvas, left, 10, std::iter::empty());
    let loaded = [Some("Rifle"), Some("Medic")];
    pips.draw_occupants(&mut canvas, (left.0, left.1 + 40), 3, loaded.into_iter());
    let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
    assert_eq!((red(318, 381), red(319, 380), red(319, 381)), (0, 0, 6));
    assert_eq!((red(361, 412), red(362, 412), red(361, 413)), (6, 0, 0));
    assert_eq!((red(319, 421), red(323, 423), red(327, 425)), (7, 9, 6));
    assert_eq!(red(334, 425), 0);

    pips.layout = PipLayout::for_profile(ProfileId::Ra2);
    pips.draw_occupants(&mut canvas, (left.0, left.1 + 40), 3, loaded.into_iter());
    let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
    assert_eq!((red(319, 421), red(323, 423), red(327, 425)), (7, 7, 6));
}

#[test]
fn aircraft_ammo_uses_projectile_art_and_disappears_when_spent() {
    use super::super::{Crop, Image};
    let tile = |x, y, w, h, red| Crop {
        img: Image::new(w, h, [red, 0, 0, 255].repeat(w * h)),
        x,
        y,
    };
    use super::super::{PipLayout, ProfileId};
    let layout = PipLayout::for_profile(ProfileId::Yuri);
    let mut resource = vec![tile(1, 4, 4, 4, 10); layout.round];
    for frame in layout.round..=16 {
        resource.push(tile(2, 2, 4, 9, frame as u8));
    }
    let mut pips = Pips {
        vehicle_brd: Some(tile(0, 0, 36, 4, 30)),
        layout,
        resource: resource.into_iter().map(Some).collect(),
        ..Pips::default()
    };
    let mut canvas = Canvas::new();
    canvas.pixels.fill(0);
    pips.draw_ammo(&mut canvas, (60, 60), 1, 3, 0);
    pips.draw_ammo(&mut canvas, (60, 80), 0, 3, 0);
    pips.draw_ammo(&mut canvas, (60, 100), 4, 6, 3);
    pips.resource.remove(layout.round - 1);
    pips.layout = PipLayout::for_profile(ProfileId::Ra2);
    pips.draw_ammo(&mut canvas, (60, 120), 1, 3, 0);
    pips.draw_ammo(&mut canvas, (60, 140), 1, 6, 3);
    let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
    assert_eq!((red(42, 62), red(43, 61), red(43, 62)), (0, 0, 13));
    assert_eq!((red(46, 70), red(47, 70), red(46, 71)), (13, 0, 0));
    assert_eq!(red(43, 82), 0);
    assert_eq!((red(43, 102), red(47, 102), red(51, 102)), (16, 15, 15));
    assert_eq!(red(43, 122), 13);
    assert_eq!((red(43, 142), red(47, 142), red(51, 142)), (15, 14, 14));
}

#[test]
fn control_rows_show_a_single_extra_slot_for_overload() {
    use rera21_match::battle::ControlLoad;
    let styles = Mobile::load(&Ini::parse(b"[Tower]\nPipScale=mindCONTROL\n").unwrap());
    assert_eq!(styles.style("tower").scale, Scale::MindControl);
    let mut load = ControlLoad {
        held: 1,
        capacity: 3,
        overloaded: false,
        flashing: false,
    };
    assert!(control_frames(load).eq([GREEN, EMPTY, EMPTY]));
    load.held = 6;
    load.overloaded = true;
    assert!(control_frames(load).eq([GREEN, GREEN, GREEN, RED]));
    load.flashing = true;
    assert!(control_frames(load).eq([GREEN, GREEN, GREEN, WHITE]));
}

#[test]
fn capacity_style_distinguishes_ammo_from_aircraft_berths() {
    let rules = Ini::parse(
        b"[Jet]\nPipScale=aMmO\nPipWrap=2\n[Host]\nSpawns=Jet\nSpawnsNumber=4\n[Empty]\nSpawns=none\n",
    ).unwrap();
    let styles = Mobile::load(&rules);
    assert_eq!(styles.style("jet").scale, Scale::Ammo { wrap: 2 });
    assert!(!styles.style("jet").spawner);
    assert!(styles.style("host").spawner);
    assert_eq!(styles.style("host").scale, Scale::None);
    assert!(!styles.style("empty").spawner);
}

#[test]
fn absorbed_cargo_uses_passenger_colors_not_garrison_silhouettes() {
    let ini = Ini::parse(
        b"[Reactor]\nPassengers=5\nPipScale=Passengers\nInfantryAbsorb=yes\nUnitAbsorb=no\n[Rifle]\nPip=white\nOccupyPip=PersonBlue\n[Medic]\nPip=blue\n[Hero]\nPip=red\n",
    ).unwrap();
    let mobile = Mobile::load(&ini);
    assert_eq!(mobile.style("Reactor").scale, Scale::Absorbed(5));
    let people = [
        ("Rifle", 1, false),
        ("Medic", 1, false),
        ("Hero", 1, false),
        ("Tank", 3, true),
    ];
    assert!(mobile.absorbed(people.into_iter()).eq([4, 4, BLUE, WHITE]));
    assert!(
        mobile
            .seats(people.into_iter())
            .eq([WHITE, BLUE, 4, BLUE, WHITE, WHITE])
    );
}

#[test]
fn map_scale_and_cargo_size_determine_the_row() {
    let mut ini = Ini::parse(b"[Bus]\nPassengers=4\nPipScale=Passengers\n[Mine]\nPipScale=Tiberium\n[Launcher]\nSpawnsNumber=1\n[Rider]\nPip=white\n[Tech]\nPip=blue\n").unwrap();
    ini.merge(&Ini::parse(b"[BUS]\nPassengers=5\n").unwrap());
    let mobile = Mobile::load(&ini);
    assert_eq!(mobile.style("bus").scale, Scale::Passengers(5));
    assert_eq!(mobile.style("MINE").scale, Scale::Storage);
    assert_eq!(mobile.style("Launcher").scale, Scale::None);
    let people = [("rider", 1, false), ("truck", 3, true), ("Tech", 2, false)];
    assert_eq!(
        mobile.seats(people.into_iter()).collect::<Vec<_>>(),
        [WHITE, BLUE, WHITE, WHITE, BLUE, WHITE]
    );
}

#[test]
fn armory_rounds_follow_the_foundation_and_omit_spent_slots() {
    use super::super::{Crop, Image, PipLayout, ProfileId};
    for profile in [ProfileId::Ra2, ProfileId::Yuri] {
        let layout = PipLayout::for_profile(profile);
        let mut resource = vec![None; layout.round + 1];
        resource[layout.round] = Some(Crop {
            img: Image::new(4, 9, [1, 0, 0, 255].repeat(4 * 9)),
            x: 2,
            y: 2,
        });
        let pips = Pips {
            layout,
            resource,
            resource_size: (8, 12),
            ..Default::default()
        };
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0);
        pips.draw_building_ammo(&mut canvas, (60, 60), 2, 3, 0);
        let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
        assert_eq!(
            (red(64, 51), red(64, 52), red(67, 60), red(67, 61)),
            (0, 1, 1, 0)
        );
        assert_eq!(
            (red(68, 53), red(68, 54), red(71, 62), red(72, 56)),
            (0, 1, 1, 0)
        );
    }
}
