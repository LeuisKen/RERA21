use super::*;

#[test]
fn seat_radar_uses_the_resolved_rule_and_preserves_named_mission_paint() {
    let rules = Ini::parse(b"[Colors]\nDarkGreen=81,200,210\nDarkSky=131,200,230\n").unwrap();
    let palette = crate::art::SeatPalette::resolve(&rules);
    let mut seats = [None; rera21_profiles::seats::SIDE_SLOTS];
    let local = [53, 191, 115, 255];
    assert_eq!(seat_rgba(0, &seats, &palette, Some(local)), local);
    seats[0] = Some(2);
    seats[4] = Some(6);
    assert_eq!(seat_rgba(0, &seats, &palette, None), palette.0[2]);
    assert_ne!(seat_rgba(0, &seats, &palette, None), local);
    assert_eq!(seat_rgba(4, &seats, &palette, None), palette.0[6]);
    assert_eq!(seat_rgba(3, &seats, &palette, None), COLOR_NEUTRAL);
}

#[test]
fn radar_unit_rgba_neutral_seat_and_campaign() {
    let mut seats = [None; rera21_profiles::seats::SIDE_SLOTS];
    assert_eq!(radar_unit_rgba(1, &seats), COLOR_ENEMY);
    assert_eq!(radar_unit_rgba(3, &seats), COLOR_NEUTRAL);
    assert_eq!(radar_unit_rgba(0, &seats), COLOR_OWN);
    seats[4] = Some(2);
    let rgb = crate::art::PLAYER_COLORS[2];
    assert_eq!(radar_unit_rgba(4, &seats), [rgb[0], rgb[1], rgb[2], 255]);
    let campaign = [None; rera21_profiles::seats::SIDE_SLOTS];
    assert_eq!(radar_unit_rgba(0, &campaign), COLOR_OWN);
    assert_eq!(radar_unit_rgba(1, &campaign), COLOR_ENEMY);
    assert_eq!(radar_unit_rgba(3, &campaign), COLOR_NEUTRAL);
}

#[test]
fn radar_offline_gate_requires_power_and_building() {
    let rules = Ini::default();
    let unit = UnitDto {
        id: 1,
        side: 0,
        kind: 2,
        x: 0,
        y: 0,
        hp: 800,
        type_id: Some("GAAIRC".into()),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    };
    assert!(!RadarSources::default().online(
        std::slice::from_ref(&unit),
        &Power {
            output: 10,
            drain: 50
        },
        &rules
    ));
    assert!(RadarSources::default().online(
        std::slice::from_ref(&unit),
        &Power {
            output: 200,
            drain: 50
        },
        &rules
    ));
    let rules = Ini::parse(b"[GAAIRC]\nRadar=no\n[Custom]\nRadar=Yes\n").unwrap();
    let mut sources = RadarSources::default();
    let mut unit = unit;
    let power = Power {
        output: 50,
        drain: 50,
    };
    assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
    unit.type_id = Some("Custom".into());
    assert!(sources.online(std::slice::from_ref(&unit), &power, &rules));
    unit.kind = 1;
    assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
    unit.kind = 2;
    unit.side = 1;
    assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
    unit.side = 0;
    unit.hp = 0;
    assert!(!sources.online(std::slice::from_ref(&unit), &power, &rules));
    assert!(!RadarSources::default().online(
        &[],
        &Power {
            output: 200,
            drain: 50
        },
        &rules
    ));
}

fn land() -> Terrain {
    let cells = (0..80)
        .flat_map(|y| (0..80).map(move |x| (x, y, 0u8, 0u8)))
        .filter(|&(x, y, ..)| (0..79).contains(&(x - y + 39)) && (0..80).contains(&(x + y - 41)));
    crate::terrain::test_terrain_with_map(40, 40, [2, 2, 36, 32], cells.collect())
}

fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
    UnitDto {
        id,
        side,
        kind,
        x,
        y,
        hp: 100,
        type_id: Some(type_id.into()),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

struct Setup {
    land: Terrain,
    units: Vec<UnitDto>,
    rules: Ini,
    vision: Option<(u32, Vec<u8>)>,
    tick: u32,
}

impl Setup {
    fn new(units: Vec<UnitDto>, rules: &str) -> Self {
        let rules = Ini::parse(rules.as_bytes()).unwrap();
        Self {
            land: land(),
            units,
            rules,
            vision: None,
            tick: 0,
        }
    }

    fn draw(&self, screen: &mut RadarScreen) -> Canvas {
        self.draw_with_field(screen, FIELD)
    }

    fn draw_with_field(&self, screen: &mut RadarScreen, field: (i32, i32)) -> Canvas {
        let mut c = Canvas::new();
        let scene = Scene {
            window: (0, 0),
            land: &self.land,
            units: &self.units,
            owners: None,
            vision: self.vision.as_ref().map(|(revision, bits)| VisionSnap {
                width: 80,
                height: 80,
                revision: *revision,
                bits,
            }),
            tick: self.tick,
            cam: self.land.world(26, 26),
            field,
            rules: &self.rules,
            trim: [1, 2, 3, 255],
        };
        let seats = [None; rera21_profiles::seats::SIDE_SLOTS];
        screen.draw(&mut c, &scene, &RadarEventState::default(), |side| {
            radar_unit_rgba(side, &seats)
        });
        c
    }

    /// Colour at the middle of a cell.
    fn cell(&self, c: &Canvas, x: i32, y: i32) -> [u8; 3] {
        let radar = self.land.radar();
        let (px, py) = radar.point(x * 256 + 128, y * 256 + 128);
        let i = 4 * ((py + radar.origin().1) as usize * c.w + (px + radar.origin().0) as usize);
        c.pixels[i..i + 3].try_into().unwrap()
    }
}

const GROUND: [u8; 3] = [48, 140, 48];
const OWN: [u8; 3] = [57, 252, 57];
const ENEMY: [u8; 3] = [252, 57, 57];

fn explored(cells: &[(i32, i32)]) -> Vec<u8> {
    let mut bits = vec![0; 80 * 80 / 8];
    for &(x, y) in cells {
        let i = (y * 80 + x) as usize;
        bits[i / 8] |= 1 << (i % 8);
    }
    bits
}

#[test]
fn shroud_hides_ground_and_others_but_not_own_units() {
    let mut setup = Setup::new(
        vec![
            unit(1, 0, 1, 30, 30, "A"),
            unit(2, 1, 1, 34, 34, "A"),
            unit(3, 1, 1, 36, 36, "A"),
        ],
        "",
    );
    let mut screen = RadarScreen::default();
    assert_eq!(setup.cell(&setup.draw(&mut screen), 34, 34), ENEMY);
    setup.vision = Some((1, explored(&[(36, 36), (38, 38)])));
    let c = setup.draw(&mut screen);
    assert_eq!(setup.cell(&c, 30, 30), OWN);
    assert_eq!(setup.cell(&c, 34, 34), [0; 3]);
    assert_eq!(setup.cell(&c, 36, 36), ENEMY);
    assert_eq!(setup.cell(&c, 38, 38), GROUND);
    // More explored ground reaches the retained picture.
    setup.vision = Some((2, explored(&[(34, 34)])));
    let c = setup.draw(&mut screen);
    assert_eq!(setup.cell(&c, 34, 34), ENEMY);
    assert_eq!(setup.cell(&c, 38, 38), [0; 3]);
}

#[test]
fn rules_decide_which_objects_have_a_dot() {
    let rules = "[Hidden]\nInvisible=yes\n[Post]\nInvisibleInGame=yes\n[Secret]\nRadarInvisible=yes\n\
            [Minor]\nInsignificant=yes\n[Shown]\nInsignificant=yes\nRadarVisible=yes\n";
    let kinds = ["Hidden", "Post", "Secret", "Minor", "Shown"];
    for (yuri, side, expect) in [
        (true, 0, [false, false, true, true, true]),
        (true, 1, [false, false, false, true, true]),
        (true, 3, [false, false, false, false, true]),
        (false, 3, [false, false, false, true, true]),
    ] {
        let units = kinds
            .iter()
            .enumerate()
            .map(|(i, id)| unit(i as u32 + 1, side, 1, 28 + 3 * i as i32, 30, id))
            .collect();
        let setup = Setup::new(units, rules);
        let c = setup.draw(&mut RadarScreen::new(yuri));
        for (i, shown) in expect.into_iter().enumerate() {
            let found = setup.cell(&c, 28 + 3 * i as i32, 30) != GROUND;
            assert_eq!(found, shown, "yuri {yuri} side {side} {}", kinds[i]);
        }
    }
}

#[test]
fn own_units_stay_on_top_and_one_pixel_leads_to_one_unit() {
    let setup = Setup::new(
        vec![unit(1, 0, 1, 30, 30, "A"), unit(2, 1, 1, 30, 30, "A")],
        "",
    );
    let mut screen = RadarScreen::default();
    let c = setup.draw(&mut screen);
    assert_eq!(setup.cell(&c, 30, 30), OWN);
    let radar = setup.land.radar();
    let (px, py) = radar.point(30 * 256 + 128, 30 * 256 + 128);
    let at = |x, y| screen.spot(&setup.land, (x + radar.origin().0, y + radar.origin().1));
    assert_eq!(
        at(px, py),
        Some(Spot {
            cell: (30, 30),
            unit: Some(1)
        })
    );
    assert_eq!(at(px + 9, py).unwrap().unit, None);
    assert_eq!(at(-1, py), None);
}

#[test]
fn a_radar_contact_resolves_the_building_cell_before_targeting() {
    let setup = Setup::new(
        vec![unit(1, 0, 2, 30, 30, "Depot")],
        "[Depot]\nFoundation=4x4\n",
    );
    let mut screen = RadarScreen::default();
    setup.draw(&mut screen);
    let radar = setup.land.radar();
    let (ox, oy) = radar.origin();
    let w = radar.plate().w;
    assert!(screen.occupants.iter().enumerate().any(|(i, &unit)| {
        if unit != 1 {
            return false;
        }
        let (px, py) = ((i % w) as i32, (i / w) as i32);
        let spot = screen.spot(&setup.land, (px + ox, py + oy)).unwrap();
        assert_eq!(spot.cell, screen.homes[&unit]);
        spot.cell != radar.cell_at(px, py)
    }));
}

#[test]
fn hits_make_own_units_blink() {
    let rules = "[General]\nFlashFrameTime=7\nRadarCombatFlashTime=49\n";
    let mut setup = Setup::new(vec![unit(1, 0, 1, 30, 30, "A")], rules);
    let mut screen = RadarScreen::default();
    screen.flash(1, 100);
    let mut phases = Vec::new();
    for tick in 100..160 {
        setup.tick = tick;
        let c = setup.draw(&mut screen);
        let inverted = setup.cell(&c, 30, 30) == OWN.map(|v| !v);
        if phases.last().is_none_or(|&(_, last)| last != inverted) {
            phases.push((tick, inverted));
        }
    }
    assert_eq!(
        phases,
        [
            (100, false),
            (107, true),
            (114, false),
            (121, true),
            (128, false),
            (135, true),
            (142, false)
        ]
    );
}

#[test]
fn stationary_radar_camera_reacts_to_zoom_and_width_without_a_simulation_step() {
    let setup = Setup::new(vec![], "");
    let mut screen = RadarScreen::default();
    setup.draw_with_field(&mut screen, (560, 464));
    let normal = screen.camera.as_ref().unwrap().frame;
    setup.draw_with_field(&mut screen, (840, 464));
    let wide = screen.camera.as_ref().unwrap().frame;
    assert!(wide[2] > normal[2]);
    assert_eq!(wide[3], normal[3]);
    setup.draw_with_field(&mut screen, (420, 232));
    let zoomed = screen.camera.as_ref().unwrap().frame;
    assert!(zoomed[2] < normal[2]);
    assert!(zoomed[3] < normal[3]);
}
