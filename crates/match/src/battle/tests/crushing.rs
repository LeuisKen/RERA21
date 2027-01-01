//! Vehicles on the way over soldiers, from the order of the player to the loss.
use super::*;

const DRIVE: &str = "{4A582741-9839-11d1-B709-00A024DDAFD1}";
const HOVER: &str = "{4A582742-9839-11d1-B709-00A024DDAFD1}";

/// A constant speed, a variable speed and a hovercraft.
const VEHICLES: [&str; 3] = ["TANK", "HAULER", "BARGE"];

type Cell = (i32, i32);

/// A soldier out of reach. A battle needs an opponent.
const WITNESS: (u32, Cell) = (99, (8, 5));

/// One vehicle at the start of a closed lane and one soldier on each listed cell.
fn lane(vehicle: &str, cells: &[Cell], soldiers: &[Cell]) -> BattleSession {
    let (width, height) = (9, 6);
    let blocked: Vec<_> = (0..width * height)
        .map(|i| (i, (i % width, i / width)))
        .filter(|(_, at)| !cells.contains(at) && *at != WITNESS.1)
        .map(|(i, _)| i)
        .collect();
    let mut units = vec![json!({
        "id": 1, "side": 0, "kind": 1, "x": cells[0].0, "y": cells[0].1, "hp": 400
    })];
    let mut types = json!({"1": vehicle});
    let guards = (2..).zip(soldiers.iter().copied());
    for (id, (x, y)) in guards.chain([WITNESS]) {
        units.push(json!({"id": id, "side": 1, "kind": 0, "x": x, "y": y, "hp": 100}));
        types[id.to_string()] = json!("GUARD");
    }
    let body = |locomotor, speed: &str| {
        vec![
            ["Strength".to_owned(), "400".to_owned()],
            ["Locomotor".to_owned(), String::from(locomotor)],
            ["Speed".to_owned(), speed.to_owned()],
            ["ROT".to_owned(), "5".to_owned()],
            ["Crusher".to_owned(), "yes".to_owned()],
        ]
    };
    let mut tank = body(DRIVE, "6");
    tank.push(["Accelerates".to_owned(), "no".to_owned()]);
    let mut barge = body(HOVER, "6");
    barge.push(["SpeedType".to_owned(), "Hover".to_owned()]);
    barge.push(["MovementZone".to_owned(), "Amphibious".to_owned()]);
    let start = json!({
        "op": "start",
        "profileId": "ra2",
        "width": width,
        "height": height,
        "blocked": blocked,
        "types": types,
        "units": units,
        "rules": {
            "InfantryTypes": [["0", "GUARD"]],
            "VehicleTypes": [["0", "TANK"], ["1", "HAULER"], ["2", "BARGE"]],
            "GUARD": [["Strength", "100"], ["Crushable", "yes"]],
            "TANK": tank,
            "HAULER": body(DRIVE, "4"),
            "BARGE": barge
        }
    });
    let mut session = BattleSession::new();
    let started = handle(&mut session, &start);
    assert!(
        matches!(started, BattleResponse::State { .. }),
        "{started:?}"
    );
    session
}

/// The position of the vehicle after every step, and the step in which each
/// soldier disappeared.
fn drive(mut session: BattleSession, (x, y): Cell) -> (Vec<Cell>, Vec<Option<usize>>) {
    session.dispatch(Request::Move { ids: vec![1], x, y });
    let living = |state: &BattleResponse| {
        let BattleResponse::State { units, .. } = state else {
            panic!("expected state, got {state:?}");
        };
        let ids = units
            .iter()
            .filter(|u| u.kind == 0 && u.hp > 0 && u.id != WITNESS.0);
        ids.map(|u| u.id).collect::<Vec<_>>()
    };
    let soldiers = living(&session.step(1, &[1]));
    let mut lost = vec![None; soldiers.len()];
    let way = (0..260)
        .map(|step| {
            let left = living(&session.step(1, &[1]));
            for (id, lost) in soldiers.iter().zip(&mut lost) {
                if !left.contains(id) {
                    lost.get_or_insert(step);
                }
            }
            let ([x, y, _], _) = session.surface_position(1).unwrap();
            (x, y)
        })
        .collect();
    (way, lost)
}

fn center((x, y): Cell) -> Cell {
    (x * 256, y * 256)
}

#[test]
fn a_turn_crushes_at_the_end_of_its_track_and_spares_the_corner() {
    for vehicle in &VEHICLES[..2] {
        for cells in [
            [(1, 1), (2, 2), (2, 3)],
            [(1, 1), (2, 1), (3, 2)],
            [(1, 2), (2, 1), (3, 2)],
        ] {
            let [_, corner, goal] = cells;
            let (free, _) = drive(lane(vehicle, &cells, &[]), goal);
            let (way, lost) = drive(lane(vehicle, &cells, &[corner, goal]), goal);
            assert_eq!(way, free, "{vehicle} {cells:?}");
            // The hull cuts the corner. It never stands on the center.
            assert!(!way.contains(&center(corner)));
            let arrival = way.iter().position(|&at| at == center(goal));
            assert!(arrival.is_some(), "{vehicle} {cells:?}");
            assert_eq!(lost, [None, arrival], "{vehicle} {cells:?}");
        }
    }
}

#[test]
fn soldiers_on_a_straight_way_live_until_the_hull_is_above_them() {
    let cells: Vec<_> = (1..8).map(|x| (x, 2)).collect();
    let soldiers = [(3, 2), (4, 2), (7, 2)];
    for vehicle in VEHICLES {
        let (free, _) = drive(lane(vehicle, &cells, &[]), (7, 2));
        let (way, lost) = drive(lane(vehicle, &cells, &soldiers), (7, 2));
        assert_eq!(way, free, "{vehicle}");
        for (cell, lost) in soldiers.into_iter().zip(lost) {
            let lost = lost.unwrap_or_else(|| panic!("{vehicle} {cell:?}"));
            let (x, _) = center(cell);
            // The hull reaches the center in this very step.
            let (before, after) = (way[lost - 1].0, way[lost].0);
            assert!(before < x && x <= after, "{vehicle} {before} {x} {after}");
        }
    }
}
