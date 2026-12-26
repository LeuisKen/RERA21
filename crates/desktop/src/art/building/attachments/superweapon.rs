//! Stages of the animation on a building that houses a superweapon.
//!
//! The housing opens shortly before the weapon is ready and closes once it is
//! recharging. Every stage is a layer of its own with its own clock, so a cut
//! supply stops the stage in progress and the rest follows afterwards.

use serde::{Deserialize, Serialize};

use super::super::{BuildingPlan, Outage, OverlayLayer};
use super::{Clock, Look, Phase, variant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

impl Stage {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Closed => "SuperAnim",
            Self::Opening => "SuperAnimTwo",
            Self::Open => "SuperAnimThree",
            Self::Closing => "SuperAnimFour",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Closed => Self::Opening,
            Self::Opening => Self::Open,
            Self::Open => Self::Closing,
            Self::Closing => Self::Closed,
        }
    }

    pub(super) fn layer(self, plan: &BuildingPlan) -> Option<&OverlayLayer> {
        plan.overlays.iter().find(|layer| layer.key == self.key())
    }
}

/// Whether the weapon wants its housing open, and since which tick.
#[derive(Clone, Copy, Debug)]
pub(super) struct Readiness {
    pub(super) open: bool,
    pub(super) changed: Option<u32>,
}

/// State shared by all layers of the building.
#[derive(Clone, Copy)]
pub(super) struct Setting {
    pub(super) online: bool,
    /// The supply comes from the grid of the house.
    pub(super) grid: bool,
    pub(super) look: Look,
    pub(super) speed: u32,
}

impl Setting {
    /// Only the grid can keep a newly attached layer still.
    pub(super) fn runs(self, layer: &OverlayLayer) -> bool {
        self.online || !self.grid || layer.outage != Outage::Hold
    }

    pub(super) fn interval(self, layer: &OverlayLayer) -> u32 {
        variant(layer, self.look).interval(self.speed)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Housing {
    pub(super) stage: Stage,
    pub(super) clock: Clock,
    /// Tick on which the current stage appeared.
    attached: u32,
}

impl Housing {
    /// A weapon that has not changed since the building stood there has no
    /// transition to show. Any other one starts from the opposite position.
    pub(super) fn attach(
        plan: &BuildingPlan,
        weapon: Readiness,
        since: u32,
        now: u32,
        setting: Setting,
    ) -> Self {
        let open = weapon.open != weapon.changed.is_some();
        let mut housing = Self::default();
        let stage = if open { Stage::Open } else { Stage::Closed };
        let online = Setting {
            online: true,
            ..setting
        };
        housing.enter(plan, stage, since, online);
        housing.advance(plan, weapon, now, online);
        if !setting.online {
            housing.switch(plan, now, setting);
        }
        housing
    }

    /// No artwork is needed while the housing rests in the requested position.
    pub(super) fn rests(&self, weapon: Readiness) -> bool {
        match self.stage {
            Stage::Closed => !weapon.open,
            Stage::Open => weapon.open,
            Stage::Opening | Stage::Closing => false,
        }
    }

    /// The open stage of some types gives way to a separate picture.
    pub(super) fn shows_standby(&self, plan: &BuildingPlan) -> bool {
        self.stage == Stage::Open
            && self.clock.phase == Phase::Absent
            && self
                .stage
                .layer(plan)
                .is_some_and(|layer| layer.outage == Outage::Replace)
    }

    fn enter(&mut self, plan: &BuildingPlan, stage: Stage, at: u32, setting: Setting) {
        let layer = stage.layer(plan);
        *self = Self {
            stage,
            clock: Clock::start(
                at,
                layer.map_or(0, |layer| setting.interval(layer)),
                layer.is_none_or(|layer| setting.runs(layer)),
            ),
            attached: at,
        };
    }

    /// Run through every stage that is due by `limit`. A stage removed by an
    /// outage waits for the supply before the weapon can move it on.
    pub(super) fn advance(
        &mut self,
        plan: &BuildingPlan,
        weapon: Readiness,
        limit: u32,
        setting: Setting,
    ) {
        while self.clock.phase != Phase::Absent && !self.rests(weapon) {
            let at = match self.stage {
                Stage::Closed | Stage::Open => {
                    Some(weapon.changed.unwrap_or(0).max(self.attached + 1))
                }
                Stage::Opening | Stage::Closing => self.clock.end(
                    self.stage
                        .layer(plan)
                        .map_or(0, |layer| variant(layer, setting.look).length()),
                ),
            };
            let Some(at) = at.filter(|&at| at <= limit) else {
                return;
            };
            self.enter(plan, self.stage.next(), at, setting);
        }
    }

    pub(super) fn switch(&mut self, plan: &BuildingPlan, now: u32, setting: Setting) {
        let Some(layer) = self.stage.layer(plan) else {
            return;
        };
        match layer.outage {
            Outage::Hold if setting.online => self.clock.resume(now),
            Outage::Hold => self.clock.hold(now),
            Outage::Remove | Outage::Replace if setting.grid => {
                if !setting.online {
                    self.clock = Clock::default();
                } else if self.clock.phase == Phase::Absent {
                    self.enter(plan, self.stage, now, setting);
                    // The weapon is checked after the supply on the same tick.
                    self.attached = now.saturating_sub(1);
                }
            }
            _ => {}
        }
    }

    pub(super) fn refit(&mut self, plan: &BuildingPlan, old: Look, now: u32, setting: Setting) {
        if let Some(layer) = self.stage.layer(plan) {
            self.clock.refit(layer, old, now, setting);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{
        BibFixtureRoot, bib_fixture_lib, raw_shp, test_art_with_palette,
    };
    use super::super::{DARK_HOUSING, Report, Row};
    use super::*;
    use crate::art::Art;
    use crate::library::Library;
    use rera21_assets::ini::Ini;
    use std::rc::Rc;

    const SPEED: u32 = 3;

    /// Three cels open and close the housing, four ticks each. The mutator
    /// ignores the supply but replaces its open stage.
    fn base() -> (BibFixtureRoot, Library, Art) {
        let px = [1u8; 16];
        let (root, lib) = bib_fixture_lib(&[
            ("body.shp", &raw_shp(4, 4, &[&px])),
            ("vat.shp", &raw_shp(4, 4, &[&px])),
            ("door.shp", &raw_shp(4, 4, &[px.as_slice(); 8])),
        ]);
        let stages = "SuperAnim=SHUT\nSuperAnimTwo=RISE\nSuperAnimThree=SPIN\nSuperAnimFour=FALL\n";
        let art = format!(
            "[BODY]\nShadow=no\n{stages}[VAT]\nShadow=no\n{stages}SuperLowPower=DARK\nSuperLowPowerPowered=no\n\
             SuperAnimPowered=no\nSuperAnimTwoPowered=no\nSuperAnimThreePowered=no\nSuperAnimFourPowered=no\n\
             SuperAnimThreePoweredEffect=yes\n\
             [SHUT]\nImage=DOOR\nLoopEnd=1\nLoopCount=-1\nRate=220\n[RISE]\nImage=DOOR\nStart=0\nEnd=3\nRate=220\n\
             [SPIN]\nImage=DOOR\nLoopEnd=8\nLoopCount=-1\nRate=220\n[FALL]\nImage=DOOR\nStart=3\nEnd=3\nRate=220\n\
             [DARK]\nImage=DOOR\nStart=7\nLoopStart=7\nLoopEnd=8\nLoopCount=-1\nRate=220\n"
        );
        let rules = "[SPHERE]\nImage=BODY\nPowered=yes\nPower=-200\n[SILO]\nImage=BODY\nPower=-200\n\
                     [MUTATOR]\nImage=VAT\nPowered=yes\nPower=-200\n";
        let art = Ini::parse(art.as_bytes()).unwrap();
        let art = test_art_with_palette(Ini::parse(rules.as_bytes()).unwrap(), art);
        (root, lib, art)
    }

    struct Site {
        row: Row,
        plan: Rc<BuildingPlan>,
        weapon: Readiness,
    }

    impl Site {
        fn new(id: &str, since: u32, weapon: Readiness) -> Self {
            let (_root, lib, mut art) = base();
            let plan = art.building_plan(&lib, id).unwrap();
            let mut row = Row::attach(7, since, true, Look::Normal, Some(&plan), SPEED);
            row.house(&plan, weapon, since, since, SPEED);
            Self { row, plan, weapon }
        }

        fn report(&self, now: u32, online: bool) -> Report {
            Report {
                now,
                online,
                look: Look::Normal,
                blackout: false,
                weapon: Some(self.weapon),
                replaced: None,
            }
        }

        fn to(&mut self, now: u32, online: bool) -> (&'static str, Option<u32>, bool) {
            let report = self.report(now, online);
            if !self.row.settled(report) {
                self.row.update(&self.plan, report, SPEED);
            }
            let housing = self.row.housing.unwrap();
            let dark = self.row.standby[DARK_HOUSING].step(now).is_some();
            (housing.stage.key(), housing.clock.step(now), dark)
        }

        fn weapon(&mut self, open: bool, at: u32) {
            self.weapon = Readiness {
                open,
                changed: Some(at),
            };
        }
    }

    const IDLE: Readiness = Readiness {
        open: false,
        changed: None,
    };

    #[test]
    fn the_housing_opens_and_closes_through_its_transitions() {
        let mut site = Site::new("SPHERE", 1, IDLE);
        assert_eq!(site.to(99, true), ("SuperAnim", Some(24), false));
        site.weapon(true, 100);
        assert_eq!(site.to(100, true), ("SuperAnimTwo", Some(0), false));
        assert_eq!(site.to(111, true), ("SuperAnimTwo", Some(2), false));
        assert_eq!(site.to(112, true), ("SuperAnimThree", Some(0), false));
        // A weapon fired during the opening closes the housing afterwards.
        site.weapon(false, 200);
        assert_eq!(site.to(200, true), ("SuperAnimFour", Some(0), false));
        site.weapon(true, 205);
        assert_eq!(site.to(211, true), ("SuperAnimFour", Some(2), false));
        assert_eq!(site.to(212, true), ("SuperAnim", Some(0), false));
        assert_eq!(site.to(213, true), ("SuperAnimTwo", Some(0), false));
        // Several steps at once end in the same place.
        assert_eq!(site.to(229, true), ("SuperAnimThree", Some(1), false));
    }

    #[test]
    fn a_scenario_building_closes_when_its_countdown_starts() {
        let weapon = Readiness {
            open: false,
            changed: Some(0),
        };
        let mut site = Site::new("SPHERE", 1, weapon);
        assert_eq!(site.to(1, true), ("SuperAnimThree", Some(0), false));
        assert_eq!(site.to(2, true), ("SuperAnimFour", Some(0), false));
        assert_eq!(site.to(14, true), ("SuperAnim", Some(0), false));
    }

    #[test]
    fn an_outage_holds_every_stage_of_a_powered_housing() {
        let mut site = Site::new("SPHERE", 1, IDLE);
        site.weapon(true, 100);
        assert_eq!(site.to(105, true).1, Some(1));
        assert_eq!(site.to(106, false), ("SuperAnimTwo", Some(1), false));
        assert_eq!(site.to(400, false), ("SuperAnimTwo", Some(1), false));
        assert_eq!(site.to(401, true), ("SuperAnimTwo", Some(2), false));
        assert_eq!(site.to(405, true), ("SuperAnimThree", Some(0), false));
        assert_eq!(site.to(410, false), ("SuperAnimThree", Some(1), false));
        // The next stage is attached without power and waits on its first cel.
        site.weapon(false, 420);
        assert_eq!(site.to(420, false), ("SuperAnimFour", Some(0), false));
        assert_eq!(site.to(500, false), ("SuperAnimFour", Some(0), false));
        assert_eq!(site.to(501, true), ("SuperAnimFour", Some(1), false));
    }

    #[test]
    fn a_type_that_only_draws_power_ignores_the_grid() {
        let (_root, lib, mut art) = base();
        let silo = art.building_plan(&lib, "SILO").unwrap();
        assert_ne!(silo.supply, super::super::Supply::Grid);
    }

    #[test]
    fn an_open_mutator_shows_its_dark_picture_and_starts_over() {
        let mut site = Site::new("MUTATOR", 1, IDLE);
        site.weapon(true, 100);
        assert_eq!(site.to(104, false), ("SuperAnimTwo", Some(1), false));
        // The opening goes on, and its successor arrives after the outage began.
        assert_eq!(site.to(116, false), ("SuperAnimThree", Some(1), false));
        assert_eq!(site.to(120, true), ("SuperAnimThree", Some(2), false));
        assert_eq!(site.to(130, false), ("SuperAnimThree", None, true));
        // The countdown moves the housing only after the layer is back.
        assert_eq!(site.to(200, true), ("SuperAnimThree", Some(0), false));
        assert_eq!(site.to(210, false), ("SuperAnimThree", None, true));
        site.weapon(false, 220);
        assert_eq!(site.to(230, false), ("SuperAnimThree", None, true));
        assert_eq!(site.to(240, true), ("SuperAnimFour", Some(0), false));
    }

    #[test]
    fn a_neutral_building_gets_its_stages_when_a_house_takes_it_over() {
        use rera21_match::battle::{BattleResponse, BattleSession};
        let (_root, lib, mut art) = base();
        let mut session = BattleSession::new();
        let mut send =
            |value: serde_json::Value| session.handle(&serde_json::to_vec(&value).unwrap());
        let started = send(serde_json::json!({
            "op": "start", "profileId": "yuri", "width": 16, "height": 16, "blocked": [],
            "rules": {
                "InfantryTypes": [["0", "ENG"]],
                "VehicleTypes": [["0", "CAR"]],
                "BuildingTypes": [["0", "SPHERE"]],
                "SuperWeaponTypes": [["0", "Warp"]],
                "ENG": [["Strength", "100"], ["Speed", "4"], ["Engineer", "yes"]],
                "CAR": [["Strength", "300"], ["Speed", "6"]],
                "SPHERE": [
                    ["Strength", "800"], ["Capturable", "yes"], ["SuperWeapon", "Warp"],
                    ["ChargedAnimTime", "1"],
                ],
                "Warp": [["RechargeTime", "5"], ["Type", "ChronoSphere"]],
            },
            "types": {"1": "ENG", "2": "CAR", "3": "SPHERE"},
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 12, "y": 12, "hp": 300},
                {"id": 3, "side": 3, "kind": 2, "x": 4, "y": 2, "hp": 800},
            ],
        }));
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );
        let mut step = |session: &mut BattleSession| {
            let state = session.handle(br#"{"op":"step","ticks":1}"#);
            art.sync_attachments(&lib, &state, session);
            let BattleResponse::State { units, .. } = state else {
                panic!("the match goes on");
            };
            let row = art.attachments.rows.iter().find(|row| row.id == 3);
            (
                units.iter().any(|u| u.id == 3 && u.side == 0),
                row.unwrap().housing.is_some(),
            )
        };
        assert_eq!(step(&mut session), (false, false));
        session.handle(br#"{"op":"capture","id":1,"target":3}"#);
        let taken = (0..60).position(|_| step(&mut session).0);
        assert!(taken.is_some());
        // The weapon of the house starts within the next step.
        assert_eq!(step(&mut session), (true, true));
    }
}
