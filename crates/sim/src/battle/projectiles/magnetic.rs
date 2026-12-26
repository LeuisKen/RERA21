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
mod tests;
