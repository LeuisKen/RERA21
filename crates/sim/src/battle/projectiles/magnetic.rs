//! The visible field between a magnetic emitter and what it aims at. It
//! opens with a shot and stays while the order lasts. Only the picture
//! reads it: the pull and the damage belong to the weapon.
use super::{Battle, Order};
use crate::battle::KIND_TANK;

const OPENING: u8 = 100;
/// The ripple clock runs down to `WRAP` and then starts again at `REPEAT`.
const WRAP: u8 = 19;
const REPEAT: u8 = 64;
/// The end away from the ripples' origin is drawn above its anchor.
const LIFT: i32 = 50;

/// Current shape in world coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldSpan {
    /// Ripples run from `near` to `far`. A field pulls vehicles, so theirs
    /// come from the vehicle. All others come from the muzzle.
    pub near: [i32; 3],
    pub far: [i32; 3],
    /// Target and muzzle at the release. The picture inside the field is
    /// displaced along this line, however far the target travels later.
    pub release: [[i32; 3]; 2],
    /// Both ends in twentieths of the way from `near` to `far`.
    pub front: u8,
    pub tail: u8,
    pub phase: u8,
}

impl FieldSpan {
    pub const STEPS: u8 = 20;
}

pub(super) struct Field {
    source: u32,
    /// Zero for a cell.
    target: u32,
    cell: (i32, i32),
    closing: bool,
    span: FieldSpan,
}

struct Ends {
    muzzle: [i32; 3],
    target: [i32; 3],
    pulls: bool,
}

impl Battle {
    /// An emitter holds one field. Later shots at the same target keep it,
    /// and a new target has to wait until the old field has closed.
    pub(super) fn open_field(&mut self, source: u32, target: u32, cell: (i32, i32)) {
        if self.projectiles.fields.iter().any(|f| f.source == source) {
            return;
        }
        let mut field = Field {
            source,
            target,
            cell,
            closing: false,
            span: FieldSpan {
                front: 1,
                phase: OPENING,
                ..FieldSpan::default()
            },
        };
        if let Some(ends) = self.field_ends(&field) {
            let [x, y, z] = ends.muzzle;
            field.span.release = [ends.target, [x, y, z + LIFT]];
            self.projectiles.fields.push(field);
        }
    }

    /// Runs after all movement and fire of a step, so both ends are where
    /// this step draws them.
    pub(in crate::battle) fn advance_fields(&mut self) {
        if self.projectiles.fields.is_empty() {
            return;
        }
        let mut fields = core::mem::take(&mut self.projectiles.fields);
        fields.retain_mut(|field| self.visit_field(field));
        self.projectiles.fields = fields;
    }

    fn visit_field(&self, field: &mut Field) -> bool {
        let ends = self.field_ends(field).filter(|_| !field.closing);
        let span = &mut field.span;
        if span.phase == WRAP {
            span.phase = REPEAT;
        }
        span.phase -= 1;
        let Some(Ends {
            muzzle,
            target,
            pulls,
        }) = ends
        else {
            // The field stays where it was and empties from `near`.
            field.closing = true;
            span.tail += 1;
            return span.tail < span.front;
        };
        let (near, mut far) = if pulls {
            (target, muzzle)
        } else {
            (muzzle, target)
        };
        far[2] += LIFT;
        (span.near, span.far) = (near, far);
        span.front = (span.front + 1).min(FieldSpan::STEPS);
        true
    }

    /// `None` once the emitter has lost, changed or released its target.
    fn field_ends(&self, field: &Field) -> Option<Ends> {
        let living = |id| self.index_of(id).filter(|&i| self.units[i].hp > 0);
        let ai = living(field.source)?;
        let (target, pulls) = match self.weapon_order(ai) {
            Order::Attack { target } | Order::Guard { target } if target == field.target => {
                let ti = living(target).filter(|_| !self.magnet_released(field.source, target))?;
                (self.object_center_256(ti), self.units[ti].kind == KIND_TANK)
            }
            Order::AttackGround { x, y, .. } if field.target == 0 && (x, y) == field.cell => {
                (self.missile_target(None, x, y), false)
            }
            _ => return None,
        };
        // Every weapon of the emitter shares the field of its first socket.
        let mount = self.agents[ai].ballistics[0].mount;
        let (yaw, hull) = self.fire_bearings(ai, field.cell);
        Some(Ends {
            muzzle: self.shell_origin(ai, mount, yaw, hull),
            target,
            pulls,
        })
    }

    pub fn magnetic_fields(&self) -> impl Iterator<Item = (u32, u32, FieldSpan)> + '_ {
        self.projectiles
            .fields
            .iter()
            .map(|f| (f.source, f.target, f.span))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, GunMount, KIND_BASE, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitSpec,
    };
    use alloc::vec;

    fn mount() -> GunMount {
        GunMount {
            flh: [100, 0, 200],
            ..Default::default()
        }
    }

    /// An emitter at (2, 2) that fires every ten steps, a vehicle at (6, 2)
    /// and a 3 by 2 structure at (2, 5).
    fn field_battle() -> Battle {
        let unit = |id, side, kind, x, y| Unit {
            id,
            side,
            x,
            y,
            kind,
            hp: 1000,
        };
        let mut b = Battle::new(
            12,
            12,
            vec![
                unit(1, SIDE_PLAYER, KIND_TANK, 2, 2),
                unit(2, SIDE_ENEMY, KIND_TANK, 6, 2),
                unit(3, SIDE_ENEMY, KIND_BASE, 2, 5),
            ],
            vec![false; 144],
        );
        assert!(b.reserve_structure(3, 3, 2));
        let spec = UnitSpec {
            max_hp: 1000,
            targets: TARGETS_GROUND,
            range_256: 8 * 256,
            damage: 1,
            rof: 10,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        };
        let idle = UnitSpec {
            targets: 0,
            damage: 0,
            ..spec
        };
        assert!(b.configure(1, spec));
        assert!(b.configure(2, idle) && b.configure(3, idle));
        let gun = Ballistics {
            magnetic: true,
            edge_1000: 1000,
            mount: mount(),
            ..Default::default()
        };
        assert!(b.configure_ballistics(1, gun, Ballistics::default()));
        b
    }

    fn span(b: &Battle) -> Option<FieldSpan> {
        assert!(b.projectiles.fields.len() < 2);
        b.magnetic_fields().next().map(|(source, _, span)| {
            assert_eq!(source, 1);
            span
        })
    }

    /// Steps up to and including the first shot.
    fn fire(b: &mut Battle) -> FieldSpan {
        for _ in 0..200 {
            assert_eq!(span(b), None);
            b.tick();
            if !b.shots().is_empty() {
                return span(b).expect("the shot opens a field");
            }
        }
        panic!("no shot");
    }

    #[test]
    fn one_field_grows_from_the_first_shot_and_outlasts_the_reload() {
        let mut b = field_battle();
        b.attack(&[1], 2);
        let first = fire(&mut b);
        assert_eq!((first.front, first.tail, first.phase), (2, 0, 99));
        let mut shots = 0;
        for step in 1..200 {
            b.tick();
            shots += b.shots().len();
            let now = span(&b).expect("the field lasts as long as the order");
            assert_eq!(i32::from(now.front), (2 + step).min(20));
            assert_eq!(now.tail, 0);
            // 99 down to 19 once, then 63 down to 19 over and over.
            let phase = if step <= 80 {
                99 - step
            } else {
                63 - (step - 81) % 45
            };
            assert_eq!(i32::from(now.phase), phase, "step {step}");
        }
        assert!(shots > 10);
    }

    #[test]
    fn ripples_leave_a_vehicle_but_run_towards_a_structure_and_a_cell() {
        let muzzle = |b: &Battle, cell| {
            let (yaw, hull) = b.fire_bearings(0, cell);
            b.shell_origin(0, mount(), yaw, hull)
        };
        let up = |[x, y, z]: [i32; 3]| [x, y, z + LIFT];

        let mut b = field_battle();
        b.attack(&[1], 2);
        let field = fire(&mut b);
        let (vehicle, gun) = ([6 * 256, 2 * 256, 0], muzzle(&b, (6, 2)));
        assert_eq!((field.near, field.far), (vehicle, up(gun)));
        assert_eq!(field.release, [vehicle, up(gun)]);

        let mut b = field_battle();
        b.attack(&[1], 3);
        let field = fire(&mut b);
        let (foundation, gun) = ([3 * 256, 5 * 256 + 128, 0], muzzle(&b, (2, 5)));
        assert_eq!((field.near, field.far), (gun, up(foundation)));
        assert_eq!(field.release, [foundation, up(gun)]);

        let mut b = field_battle();
        b.agents[0].order = Order::AttackGround {
            x: 6,
            y: 6,
            scenery: false,
        };
        b.open_field(1, 0, (6, 6));
        b.advance_fields();
        let field = span(&b).unwrap();
        let ends = (muzzle(&b, (6, 6)), up([6 * 256, 6 * 256, 0]));
        assert_eq!((field.near, field.far), ends);
    }

    #[test]
    fn a_field_follows_a_lifted_vehicle_and_keeps_its_first_direction() {
        let mut b = field_battle();
        b.agents[0].order = Order::Attack { target: 2 };
        b.open_field(1, 2, (6, 2));
        b.advance_fields();
        let release = span(&b).unwrap().release;
        b.units[1].x = 5;
        b.agents[1].motion.air_height = 300;
        b.advance_fields();
        let field = span(&b).unwrap();
        assert_eq!(field.near, [5 * 256, 2 * 256, 300]);
        assert_eq!(field.release, release);
    }

    #[test]
    fn a_field_freezes_and_empties_when_its_order_ends() {
        type End = fn(&mut Battle);
        let ends: [End; 4] = [
            |b| b.agents[0].order = Order::Idle,
            |b| b.agents[0].order = Order::Attack { target: 3 },
            |b| b.units[1].hp = 0,
            |b| b.units[0].hp = 0,
        ];
        for (case, end) in ends.into_iter().enumerate() {
            for grown in [3, 40] {
                let mut b = field_battle();
                b.agents[0].order = Order::Attack { target: 2 };
                b.open_field(1, 2, (6, 2));
                for _ in 0..grown {
                    b.advance_fields();
                }
                let open = span(&b).unwrap();
                end(&mut b);
                b.units[1].x = 9;
                for tail in 1..open.front {
                    b.advance_fields();
                    // A later shot waits until the old field is gone.
                    b.open_field(1, 3, (2, 5));
                    let now = span(&b).unwrap();
                    assert_eq!((now.near, now.far), (open.near, open.far), "case {case}");
                    assert_eq!((now.tail, now.front), (tail, open.front), "case {case}");
                    // The target coming back does not open it again.
                    b.agents[0].order = Order::Attack { target: 2 };
                }
                b.advance_fields();
                assert_eq!(span(&b), None, "case {case}");
            }
        }
    }

    #[test]
    fn a_released_vehicle_closes_the_field() {
        let mut b = field_battle();
        b.configure_magnetic_motion(2, [24, 8, 32, 8, 4, 0, 0]);
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(b.status_magnetic_acquire(0, 1, 5000));
        b.open_field(1, 2, (6, 2));
        b.advance_fields();
        b.advance_fields();
        assert_eq!(span(&b).unwrap().tail, 0);
        b.agents[0].order = Order::Idle;
        b.tick_status();
        b.agents[0].order = Order::Attack { target: 2 };
        assert!(b.magnet_released(1, 2));
        b.advance_fields();
        assert_eq!(span(&b).unwrap().tail, 1);
    }

    #[test]
    fn a_field_is_a_picture_and_leaves_the_stamps_alone() {
        let mut b = field_battle();
        let (save, sync) = (b.save_stamp(), b.sync_stamp());
        b.agents[0].order = Order::Attack { target: 2 };
        let mut other = field_battle();
        other.agents[0].order = Order::Attack { target: 2 };
        b.open_field(1, 2, (6, 2));
        assert_eq!(b.projectiles.fields.len(), 1);
        assert_eq!(b.save_stamp(), other.save_stamp());
        assert_eq!(b.sync_stamp(), other.sync_stamp());
        assert_ne!((save, sync), (b.save_stamp(), b.sync_stamp()));
    }
}
