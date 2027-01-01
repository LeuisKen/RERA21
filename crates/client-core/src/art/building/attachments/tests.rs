use super::super::tests::{BibFixtureRoot, bib_fixture_lib, raw_shp, test_art_with_palette};
use super::*;
use rera21_assets::ini::Ini;

const SPEED: u32 = 3;
const FIRST: usize = 1;
const SECOND: usize = 2;

/// A crane that needs power, a cloth that does not, and a light.
fn yard() -> (BibFixtureRoot, Library, Art) {
    let px = [1u8; 16];
    let (root, lib) = bib_fixture_lib(&[
        ("body.shp", &raw_shp(4, 4, &[&px])),
        ("lamp.shp", &raw_shp(4, 4, &[&px])),
        ("both.shp", &raw_shp(4, 4, &[&px])),
        ("plant.shp", &raw_shp(4, 4, &[&px])),
        ("crane.shp", &raw_shp(4, 4, &[px.as_slice(); 16])),
        ("grey.shp", &raw_shp(4, 4, &[px.as_slice(); 2])),
        ("cloth.shp", &raw_shp(4, 4, &[px.as_slice(); 15])),
    ]);
    let art = Ini::parse(
        b"[BODY]\nShadow=no\nActiveAnim=CRANE\nActiveAnimDamaged=CRANED\n\
              ActiveAnimTwo=CLOTH\nActiveAnimTwoPowered=no\n\
              [LAMP]\nShadow=no\nActiveAnim=CRANE\nActiveAnimPowered=no\nActiveAnimPoweredLight=yes\n\
              [BOTH]\nShadow=no\nActiveAnim=CRANE\nActiveAnimPoweredLight=yes\nActiveAnimTwo=CLOTH\n\
              ActiveAnimTwoPowered=no\nActiveAnimTwoPoweredEffect=yes\n\
              [PLANT]\nShadow=no\nActiveAnim=CRANE\nActiveAnimDamaged=CRANED\nActiveAnimPowered=no\n\
              ActiveAnimPoweredSpecial=yes\nActiveAnimTwo=CLOTH\nLowPower=GREY\nLowPowerDamaged=GREYD\nLowPowerPowered=no\n\
              [GREY]\nLoopEnd=1\nLoopCount=-1\nRate=400\n\
              [GREYD]\nImage=GREY\nStart=1\nLoopStart=1\nLoopEnd=2\nLoopCount=-1\nRate=400\n\
              [CRANE]\nLoopEnd=8\nLoopCount=-1\nRate=220\n\
              [CRANED]\nImage=CRANE\nStart=8\nLoopStart=8\nLoopEnd=16\nLoopCount=-1\nRate=220\n\
              [CLOTH]\nLoopEnd=15\nLoopCount=-1\nRate=250\n",
    ).unwrap();
    let rules = Ini::parse(
        b"[POLE]\nImage=BODY\n[WELL]\nImage=BODY\nNeedsEngineer=yes\n\
              [DISH]\nImage=BODY\nPowered=yes\nPower=-50\n[MILL]\nImage=BODY\nPower=-50\n\
              [COIL]\nImage=LAMP\nPowered=yes\nPower=-75\n\
              [TWIN]\nImage=BOTH\nPowered=yes\nPower=-75\n\
              [REACTOR]\nImage=PLANT\nPoweredSpecial=yes\nPower=200\n",
    )
    .unwrap();
    (root, lib, test_art_with_palette(rules, art))
}

fn report(now: u32, row: &Row) -> Report {
    Report {
        now,
        online: row.online,
        look: row.look,
        blackout: false,
        weapon: None,
        replaced: None,
    }
}

fn cels(row: &Row, plan: &BuildingPlan, now: u32) -> Vec<Option<usize>> {
    slots(plan)
        .map(|(slot, layer)| Some(variant(layer, row.look).cel(row.clocks[slot].step(now)?)))
        .collect()
}

#[test]
fn supply_follows_the_type_and_never_its_owner() {
    let (_root, lib, mut art) = yard();
    for (id, supply) in [
        ("POLE", Supply::Constant),
        ("WELL", Supply::Commissioned),
        ("DISH", Supply::Grid),
        ("MILL", Supply::Switched),
    ] {
        assert_eq!(art.building_plan(&lib, id).unwrap().supply, supply, "{id}");
    }
}

#[test]
fn an_outage_keeps_the_cel_and_its_timer() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "DISH").unwrap();
    let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
    assert_eq!(cels(&row, &plan, 12), [Some(2), Some(3)]);
    // The crane is due on tick 13, but the supply is checked first.
    row.switch(&plan, false, 13, SPEED);
    assert_eq!(cels(&row, &plan, 13), [Some(2), Some(4)]);
    assert_eq!(cels(&row, &plan, 90), [Some(2), Some(14)]);
    // The timer expired meanwhile. The next cel follows at once.
    row.switch(&plan, true, 91, SPEED);
    assert_eq!(cels(&row, &plan, 91)[0], Some(3));
    assert_eq!(cels(&row, &plan, 94)[0], Some(3));
    assert_eq!(cels(&row, &plan, 95)[0], Some(4));
    // A short outage does not restart an unfinished cel.
    row.switch(&plan, false, 96, SPEED);
    row.switch(&plan, true, 97, SPEED);
    assert_eq!(cels(&row, &plan, 98)[0], Some(4));
    assert_eq!(cels(&row, &plan, 99)[0], Some(5));
}

#[test]
fn lights_leave_with_the_grid_and_return_from_their_first_cel() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "COIL").unwrap();
    let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
    assert_eq!(cels(&row, &plan, 9), [Some(2)]);
    row.switch(&plan, false, 10, SPEED);
    assert_eq!(cels(&row, &plan, 10), [None]);
    // Damage does not attach a layer that is not there.
    row.refit(&plan, Look::Damaged, 11, SPEED);
    assert_eq!(cels(&row, &plan, 11), [None]);
    row.switch(&plan, true, 20, SPEED);
    assert_eq!(cels(&row, &plan, 20), [Some(0)]);
    assert_eq!(cels(&row, &plan, 24), [Some(1)]);
    assert_eq!(
        cels(
            &Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED),
            &plan,
            9
        ),
        [None]
    );
}

#[test]
fn the_first_flag_decides_and_a_held_layer_waits_on_its_first_cel() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "TWIN").unwrap();
    // The crane is both `Powered` and `PoweredLight`, the cloth has a `PoweredEffect`.
    let mut row = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
    assert_eq!(cels(&row, &plan, 40), [Some(0), None]);
    row.switch(&plan, true, 41, SPEED);
    assert_eq!(cels(&row, &plan, 41), [Some(1), Some(0)]);
    assert_eq!(cels(&row, &plan, 45), [Some(2), Some(1)]);
    row.switch(&plan, false, 46, SPEED);
    assert_eq!(cels(&row, &plan, 90), [Some(2), None]);
}

#[test]
fn a_blackout_swaps_the_marked_layers_for_one_picture() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "REACTOR").unwrap();
    let look = |row: &Row, now| {
        let dark = plan
            .overlays
            .iter()
            .find(|layer| layer.key == "LowPower")
            .unwrap();
        let step = row.standby[BLACKOUT].step(now);
        (
            cels(row, &plan, now),
            step.map(|step| variant(dark, row.look).cel(step)),
        )
    };
    let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
    row.update(&plan, report(9, &row), SPEED);
    assert_eq!(look(&row, 9), (vec![Some(2), Some(2)], None));
    let dark = Report {
        blackout: true,
        ..report(10, &row)
    };
    assert!(!row.settled(dark));
    row.update(&plan, dark, SPEED);
    assert!(row.settled(dark));
    assert_eq!(look(&row, 10), (vec![None, Some(3)], Some(0)));
    // Damage selects the other picture, and later the other sequence.
    row.update(
        &plan,
        Report {
            look: Look::Damaged,
            blackout: true,
            ..report(20, &row)
        },
        SPEED,
    );
    assert_eq!(look(&row, 20), (vec![None, Some(6)], Some(1)));
    row.update(&plan, report(1010, &row), SPEED);
    assert_eq!(look(&row, 1010).1, None);
    assert_eq!(cels(&row, &plan, 1010)[0], Some(8));
    assert_eq!(cels(&row, &plan, 1014)[0], Some(9));

    // Completed in the dark: nothing to remove, but it starts over with the rest.
    let mut late = Row::attach(8, 50, true, Look::Normal, Some(&plan), SPEED);
    late.blackout = true;
    assert!(late.settled(Report {
        blackout: true,
        ..report(58, &late)
    }));
    assert_eq!(look(&late, 58), (vec![Some(2), Some(2)], None));
    late.update(&plan, report(60, &late), SPEED);
    assert_eq!(cels(&late, &plan, 60)[0], Some(0));
}

#[test]
fn new_artwork_continues_the_position_with_a_fresh_timer() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "POLE").unwrap();
    let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
    // Eleven crane steps leave three after the completed repetition.
    assert_eq!(cels(&row, &plan, 47), [Some(3), Some(0)]);
    row.refit(&plan, Look::Damaged, 47, SPEED);
    assert_eq!(cels(&row, &plan, 47), [Some(11), Some(0)]);
    assert_eq!(cels(&row, &plan, 49), [Some(11), Some(0)]);
    assert_eq!(cels(&row, &plan, 50), [Some(11), Some(1)]);
    assert_eq!(cels(&row, &plan, 51), [Some(12), Some(1)]);
}

#[test]
fn an_uncaptured_site_waits_until_it_is_captured_or_damaged() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "WELL").unwrap();
    let idle = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
    assert_eq!(cels(&idle, &plan, 100), [Some(0), Some(3)]);
    let mut captured = idle;
    captured.switch(&plan, true, 100, SPEED);
    assert_eq!(cels(&captured, &plan, 100)[0], Some(1));
    let mut damaged = idle;
    damaged.refit(&plan, Look::Damaged, 100, SPEED);
    assert_eq!(cels(&damaged, &plan, 103)[0], Some(8));
    assert_eq!(cels(&damaged, &plan, 104)[0], Some(9));
    // The grid does hold a damaged layer.
    let plan = art.building_plan(&lib, "DISH").unwrap();
    let mut offline = Row::attach(7, 1, false, Look::Normal, Some(&plan), SPEED);
    offline.refit(&plan, Look::Damaged, 100, SPEED);
    assert_eq!(cels(&offline, &plan, 200)[0], Some(8));
}

#[test]
fn a_replaced_head_restarts_both_active_layers_but_not_the_idle_one() {
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "POLE").unwrap();
    let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
    row.clocks[0] = row.clocks[FIRST];
    let idle = row.clocks[0];
    row.restart(&plan, 30, SPEED);
    assert_eq!(row.clocks[FIRST].step(33), Some(0));
    assert_eq!(row.clocks[FIRST].step(34), Some(1));
    assert_eq!(row.clocks[SECOND].since, 30);
    assert_eq!(row.clocks[0], idle);
}

#[test]
fn match_steps_drive_every_owner_and_saved_clocks_resume() {
    let (_root, lib, mut art) = yard();
    let mut session = BattleSession::new();
    let mut send = |value: serde_json::Value| session.handle(&serde_json::to_vec(&value).unwrap());
    let mut state = send(serde_json::json!({
        "op": "start", "profileId": "ra2", "width": 16, "height": 16, "blocked": [],
        "rules": {
            "BuildingTypes": [["0", "POLE"], ["1", "WELL"], ["2", "DISH"], ["3", "MILL"]],
            "POLE": [["Strength", "20"], ["Insignificant", "yes"]],
            "WELL": [["Strength", "1000"], ["NeedsEngineer", "yes"], ["Capturable", "yes"]],
            "DISH": [["Strength", "1000"], ["Powered", "yes"], ["Power", "-50"]],
            "MILL": [["Strength", "1000"], ["Power", "-50"]],
        },
        "types": {"1": "POLE", "2": "WELL", "3": "DISH", "4": "MILL"},
        "units": [
            {"id": 1, "side": 3, "kind": 2, "x": 1, "y": 1, "hp": 20},
            {"id": 2, "side": 3, "kind": 2, "x": 4, "y": 1, "hp": 1000},
            {"id": 3, "side": 1, "kind": 2, "x": 7, "y": 1, "hp": 1000},
            {"id": 4, "side": 1, "kind": 2, "x": 10, "y": 1, "hp": 1000},
            {"id": 5, "side": 0, "kind": 1, "x": 1, "y": 12, "hp": 240},
        ],
    }));
    assert!(
        matches!(state, BattleResponse::State { tick: 0, .. }),
        "{state:?}"
    );
    for _ in 0..13 {
        state = session.handle(br#"{"op":"step","ticks":1}"#);
        art.sync_attachments(&lib, &state, &session);
    }
    let steps = |art: &Art, id| {
        let steps = art.attachments.steps(Playback::of(13, id)).unwrap().looping;
        (steps[FIRST], steps[SECOND])
    };
    // Twelve ticks after the first step: four-tick crane, three-tick cloth.
    assert_eq!(steps(&art, 1), (Some(3), Some(4)), "neutral pole");
    assert_eq!(
        steps(&art, 2),
        (Some(0), Some(4)),
        "waiting for its first capture"
    );
    assert_eq!(
        steps(&art, 3),
        (Some(0), Some(4)),
        "grid without a generator"
    );
    assert_eq!(
        steps(&art, 4),
        (Some(3), Some(4)),
        "draws power without needing it"
    );
    assert!(
        art.attachments.steps(Playback::of(13, 5)).is_none(),
        "not a structure"
    );

    let saved = serde_json::to_vec(&art.attachments.saved()).unwrap();
    let mut loaded = Attachments::default();
    loaded.restore(serde_json::from_slice(&saved).unwrap());
    assert_eq!(loaded.rows, art.attachments.rows);
}

#[test]
fn storage_layers_keep_their_initial_order_across_a_restore() {
    use super::super::{OverlayClock, StructurePose, composite_key, tray_stage};
    let (_root, lib, mut art) = yard();
    let plan = art.building_plan(&lib, "DISH").unwrap();
    let mut rows = Attachments::default();
    let mut keys = Vec::new();
    for (tray, expected) in [
        (TrayLayout::Current, vec!["ActiveAnim"]),
        (TrayLayout::Authored, vec!["ActiveAnim", "ActiveAnimTwo"]),
        (TrayLayout::Refreshed, vec!["ActiveAnimTwo", "ActiveAnim"]),
    ] {
        let mut row = Row::attach(7, 1, true, Look::Normal, Some(&plan), SPEED);
        row.traits.tray = tray;
        rows.rows = vec![row];
        let mut restored = Attachments::default();
        restored.restore(rows.saved());
        let clock = OverlayClock {
            tick: 12,
            speed: SPEED,
            head: None,
            servicing: false,
            absorber: None,
            housing: None,
            tray: Some(tray_stage(0, 200)),
            steps: restored.steps(Playback::of(12, 7)),
        };
        let visible: Vec<_> = clock
            .layers(&plan)
            .filter(|l| l.key.starts_with("Active") && clock.frame(l, &l.normal).is_some())
            .map(|l| l.key)
            .collect();
        assert_eq!(visible, expected);
        let key = composite_key("DISH", 1, clock, &StructurePose::default(), &plan);
        assert!(!keys.contains(&key));
        keys.push(key);
    }
}
