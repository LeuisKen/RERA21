//! Map radiation sites, per-cell levels, periodic damage, decay, and
//! area-fire deploy pulses (Deployer + DeployFire + AreaFire + RadLevel).
//!
//! Baseline: map radiation trait + `[Radiation]` rules + warhead `RadLevel`
//! site creation + deployer rad deploy cooldown / retract.
//! Integer-only: level falloff uses ceil-lerp; `RadLevelFactor` is milliscale
//! (1000 = 1.0) so fractional values like 0.2 stay exact as 200.
//!
//! Periodic damage keeps milliscale through warhead verses, veteran STRONGER,
//! and crate armor, then truncates once before [`Battle::power_damage`].
//! ImmuneToRadiation applies when the bound warhead has `Radiation=yes`;
//! ground-unit landing filters and one dose per techno per pass are unchanged.
//!
//! Clocks arm on the first field tick after sites appear (delay − 1), not at
//! create time — matching the baseline one-tick arming step. Densified levels
//! grow via sort-merge scratch buffers so large maps are not truncated at the
//! soft reserve sizes and mid-vec inserts are avoided.

use alloc::vec::Vec;

use super::super::{Battle, KIND_BASE, MOBILITY_FLY, VeteranRate};

/// Soft reserve for simultaneous rad sites (grows past this; not a hard cap).
const SITE_RESERVE: usize = 512;
/// Soft reserve for densified level rows (grows past this; not a hard cap).
const LEVEL_RESERVE: usize = 8192;
/// Soft reserve on simultaneous area-fire rad deployers (grows past this; not a hard cap).
const DEPLOYER_RESERVE: usize = 512;
/// Initial prepare delay before the first deploy fire (baseline `15 + other ROF`).
const DEPLOY_PREP_BASE: u16 = 15;

/// Rules knobs for radiation (from `[Radiation]`).
///
/// `level_factor` / `light_factor` / `tint_factor` are milliscale (1000 = 1.0).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RadiationRules {
    pub application_delay: u16,
    pub duration_multiple: u16,
    pub level_delay: u16,
    /// Milliscale damage multiplier; classic `RadLevelFactor=0.2` → 200.
    pub level_factor: u16,
    pub level_max: u16,
    pub light_delay: u16,
    pub light_factor: u16,
    pub tint_factor: u16,
}

impl Default for RadiationRules {
    fn default() -> Self {
        Self {
            application_delay: 15,
            duration_multiple: 1,
            level_delay: 15,
            level_factor: 1000,
            level_max: 500,
            light_delay: 15,
            light_factor: 1000,
            tint_factor: 1000,
        }
    }
}

/// Compact bind for an area-fire radiation deployer (no unit type names).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RadDeployBind {
    pub level: u16,
    pub radius_256: u16,
    pub fire_once: bool,
    /// Auto-undeploy ticks after deploy (`0` = stay until toggled / leave).
    pub undeploy_delay: u16,
}

/// One authored / warhead-spawned radiation epicenter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RadSite {
    pub x: i16,
    pub y: i16,
    pub level: u16,
    pub radius_256: u16,
}

/// Sparse per-cell accumulated level (sorted by packed cell key).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RadLevel {
    key: u32,
    level: u16,
}

/// Per-unit area-fire rad deploy state (sorted by id).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RadDeployer {
    id: u32,
    level: u16,
    radius_256: u16,
    fire_once: bool,
    undeploy_delay: u16,
    deployed: bool,
    /// Ticks left in PreparingToFire before a cooldown / fire check.
    prep: u16,
    fire_count: u16,
    /// Remaining auto-undeploy ticks while deployed (`None` = not armed).
    auto_left: Option<u16>,
    /// Absolute battle tick of the last successful deploy / undeploy swap.
    switched_at: Option<u32>,
}

/// Radiation subsystem owned by [`super::Field`].
pub(super) struct Radiation {
    pub rules: RadiationRules,
    sites: Vec<RadSite>,
    levels: Vec<RadLevel>,
    revision: u64,
    /// Ticks until next damage pass (`None` = idle / not armed).
    next_damage: Option<u16>,
    /// Ticks until next decay pass.
    next_decay: Option<u16>,
    /// Unit ids immune to radiation (sorted). Match binds from techno flags.
    immune: Vec<u32>,
    /// Area-fire deployers (sorted by id).
    deployers: Vec<RadDeployer>,
    /// Scratch occupant ids for one cell.
    scratch: Vec<u32>,
    /// Pending densify contributions (sorted + merged on commit).
    pending: Vec<RadLevel>,
    /// Merge output buffer (swapped with `levels`).
    merge_buf: Vec<RadLevel>,
    /// Bound `RadSiteWarhead` verses (millipercent; missing slots stay 1000).
    site_verses: [i32; 11],
    /// Warhead `Radiation=yes` — when set, techno ImmuneToRadiation skips the dose.
    site_radiation: bool,
}

impl Default for Radiation {
    fn default() -> Self {
        let mut rad = Self {
            rules: RadiationRules::default(),
            sites: Vec::new(),
            levels: Vec::new(),
            revision: 0,
            next_damage: None,
            next_decay: None,
            immune: Vec::new(),
            deployers: Vec::new(),
            scratch: Vec::new(),
            pending: Vec::new(),
            merge_buf: Vec::new(),
            site_verses: [1000; 11],
            site_radiation: true,
        };
        rad.sites.reserve(SITE_RESERVE);
        rad.levels.reserve(LEVEL_RESERVE);
        rad.pending.reserve(LEVEL_RESERVE);
        rad.merge_buf.reserve(LEVEL_RESERVE);
        rad.deployers.reserve(DEPLOYER_RESERVE);
        rad
    }
}

impl Radiation {
    pub(super) fn clear(&mut self) {
        self.sites.clear();
        self.levels.clear();
        self.next_damage = None;
        self.next_decay = None;
        self.immune.clear();
        self.deployers.clear();
        self.scratch.clear();
        self.pending.clear();
        self.merge_buf.clear();
    }

    pub(super) fn set_rules(&mut self, rules: RadiationRules) {
        self.rules = rules;
    }

    /// Bind map `RadSiteWarhead` verses / Radiation flag for periodic cell damage.
    pub(super) fn set_site_warhead(&mut self, verses: [i32; 11], radiation: bool) {
        self.site_verses = verses;
        self.site_radiation = radiation;
    }

    pub(super) fn set_immune(&mut self, id: u32, immune: bool) {
        match self.immune.binary_search(&id) {
            Ok(i) => {
                if !immune {
                    self.immune.remove(i);
                }
            }
            Err(i) => {
                if immune {
                    self.immune.insert(i, id);
                }
            }
        }
    }

    pub(super) fn forget_unit(&mut self, id: u32) {
        if let Ok(i) = self.immune.binary_search(&id) {
            self.immune.remove(i);
        }
        if let Ok(i) = self.deployers.binary_search_by_key(&id, |d| d.id) {
            self.deployers.remove(i);
        }
    }

    pub(super) fn is_immune(&self, id: u32) -> bool {
        self.immune.binary_search(&id).is_ok()
    }

    pub(super) fn site_count(&self) -> usize {
        self.sites.len()
    }

    pub(super) fn level_at(&self, x: i32, y: i32) -> u16 {
        let key = pack_xy(x, y);
        match self.levels.binary_search_by_key(&key, |r| r.key) {
            Ok(i) => self.levels[i].level,
            Err(_) => 0,
        }
    }

    pub(super) fn site_level_at(&self, x: i32, y: i32) -> u16 {
        self.sites
            .iter()
            .find(|s| i32::from(s.x) == x && i32::from(s.y) == y)
            .map(|s| s.level)
            .unwrap_or(0)
    }

    pub(super) fn deployer_index(&self, id: u32) -> Option<usize> {
        self.deployers.binary_search_by_key(&id, |d| d.id).ok()
    }

    pub(super) fn has_deployer(&self, id: u32) -> bool {
        self.deployer_index(id).is_some()
    }

    pub(super) fn is_deployed(&self, id: u32) -> bool {
        self.deployer_index(id)
            .is_some_and(|i| self.deployers[i].deployed)
    }

    pub(super) fn deployer_switched_at(&self, id: u32) -> Option<u32> {
        self.deployer_index(id)
            .and_then(|i| self.deployers[i].switched_at)
    }

    /// Bind / replace area-fire rad deploy knobs for a living unit.
    pub(super) fn configure_deployer(&mut self, id: u32, bind: RadDeployBind) -> bool {
        if bind.level == 0 || bind.radius_256 == 0 {
            return false;
        }
        match self.deployers.binary_search_by_key(&id, |d| d.id) {
            Ok(i) => {
                let row = &mut self.deployers[i];
                row.level = bind.level;
                row.radius_256 = bind.radius_256;
                row.fire_once = bind.fire_once;
                row.undeploy_delay = bind.undeploy_delay;
                // Keep live deploy state; only refresh weapon knobs.
                true
            }
            Err(i) => {
                self.deployers.insert(
                    i,
                    RadDeployer {
                        id,
                        level: bind.level,
                        radius_256: bind.radius_256,
                        fire_once: bind.fire_once,
                        undeploy_delay: bind.undeploy_delay,
                        deployed: false,
                        prep: 0,
                        fire_count: 0,
                        auto_left: None,
                        switched_at: None,
                    },
                );
                true
            }
        }
    }

    /// Deploy judgment cooldown (ticks) before the next site reinforce.
    ///
    /// Mirrors baseline: `max(0, siteLevel * durationMultiple - levelDelay)`,
    /// with a quarter-duration credit on the second pulse (`fire_count == 1`).
    pub(super) fn deploy_fire_cooldown(
        &self,
        site_level: u16,
        weapon_level: u16,
        fire_count: u16,
    ) -> u32 {
        if site_level == 0 {
            return 0;
        }
        let multiple = u32::from(self.rules.duration_multiple.max(1));
        let level_delay = u32::from(self.rules.level_delay);
        let mut cool = u32::from(site_level)
            .saturating_mul(multiple)
            .saturating_sub(level_delay);
        if fire_count == 1 {
            let credit = multiple.saturating_mul(u32::from(weapon_level)) / 4;
            cool = cool.saturating_sub(credit);
        }
        cool
    }

    /// Create / reinforce a site. Only positive added level is applied.
    ///
    /// Clocks stay unarmed here; the next [`Battle::tick_radiation`] arms them
    /// with `delay − 1` so the first dose / decay is not one tick early.
    pub(super) fn create_site(&mut self, x: i32, y: i32, rad_level: u16, radius_256: u16) -> bool {
        if rad_level == 0 || radius_256 == 0 {
            return false;
        }
        if x < i32::from(i16::MIN) || x > i32::from(i16::MAX) {
            return false;
        }
        if y < i32::from(i16::MIN) || y > i32::from(i16::MAX) {
            return false;
        }
        let sx = x as i16;
        let sy = y as i16;
        let existing = self.sites.iter().position(|s| s.x == sx && s.y == sy);
        let added = match existing {
            Some(i) => {
                let cur = self.sites[i].level;
                if rad_level <= cur {
                    return false;
                }
                let add = rad_level - cur;
                self.sites[i].level = rad_level;
                self.sites[i].radius_256 = radius_256;
                add
            }
            None => {
                self.sites.push(RadSite {
                    x: sx,
                    y: sy,
                    level: rad_level,
                    radius_256,
                });
                rad_level
            }
        };
        let use_radius = match existing {
            Some(i) => self.sites[i].radius_256,
            None => radius_256,
        };
        self.emit_disk(x, y, use_radius, added);
        self.commit_pending();
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Push circular falloff contributions into `pending` (no level mutation yet).
    fn emit_disk(&mut self, cx: i32, cy: i32, radius_256: u16, rad_level: u16) {
        let r = (i32::from(radius_256) + 255) / 256;
        if r <= 0 || rad_level == 0 {
            return;
        }
        for dy in -r..=r {
            for dx in -r..=r {
                // Circular falloff in map coordinates. L - floor(L * d / r)
                // keeps the exact ceiling without floating-point drift.
                let squared = ((dx * dx + dy * dy) as u64) << 16;
                if squared >= u64::from(radius_256).pow(2) {
                    continue;
                }
                let level = u64::from(rad_level);
                let loss = (level * level * squared).isqrt() / u64::from(radius_256);
                let fall = (level - loss) as u32;
                if fall == 0 {
                    continue;
                }
                let x = cx.saturating_add(dx);
                let y = cy.saturating_add(dy);
                self.pending.push(RadLevel {
                    key: pack_xy(x, y),
                    level: fall as u16,
                });
            }
        }
    }

    /// Sort-merge `pending` into `levels` without mid-vec inserts.
    fn commit_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        self.pending.sort_unstable_by_key(|row| row.key);
        coalesce_pending(&mut self.pending);

        self.merge_buf.clear();
        let mut i = 0usize;
        let mut j = 0usize;
        while i < self.levels.len() && j < self.pending.len() {
            let left = self.levels[i];
            let right = self.pending[j];
            if left.key < right.key {
                self.merge_buf.push(left);
                i += 1;
            } else if left.key > right.key {
                self.merge_buf.push(right);
                j += 1;
            } else {
                let next = left.level.saturating_add(right.level);
                self.merge_buf.push(RadLevel {
                    key: left.key,
                    level: next,
                });
                i += 1;
                j += 1;
            }
        }
        if i < self.levels.len() {
            self.merge_buf.extend_from_slice(&self.levels[i..]);
        }
        if j < self.pending.len() {
            self.merge_buf.extend_from_slice(&self.pending[j..]);
        }
        self.pending.clear();
        core::mem::swap(&mut self.levels, &mut self.merge_buf);
    }

    /// Rebuild densified levels from living sites (after decay).
    fn rebuild_levels(&mut self) {
        self.levels.clear();
        self.pending.clear();
        // Take sites out so we can call emit_disk without borrow clash.
        let sites = core::mem::take(&mut self.sites);
        for site in &sites {
            self.emit_disk(
                i32::from(site.x),
                i32::from(site.y),
                site.radius_256,
                site.level,
            );
        }
        self.sites = sites;
        self.commit_pending();
    }

    pub(super) fn apply_decay(&mut self, amount: u16) {
        if amount == 0 || self.sites.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.sites.len() {
            let next = self.sites[i].level.saturating_sub(amount);
            if next == 0 {
                self.sites.swap_remove(i);
            } else {
                self.sites[i].level = next;
                i += 1;
            }
        }
        self.rebuild_levels();
        self.revision = self.revision.wrapping_add(1);
        if self.sites.is_empty() {
            // The map dose interval freezes between fields. Only decay restarts.
            self.next_decay = None;
        }
    }

    /// Pre-modifier cell dose probe (floor of level × factor). Live hits use
    /// [`rad_dose_hp`] so verses / veteran / crate share one final trunc.
    #[cfg(test)]
    pub(super) fn cell_damage(&self, level: u16) -> i32 {
        let capped = level.min(self.rules.level_max);
        let factor = self.rules.level_factor;
        if capped == 0 || factor == 0 {
            return 0;
        }
        (u32::from(capped) * u32::from(factor) / 1000) as i32
    }
}

/// Final HP from one radiation hit. Order: verses → veteran armor → crate armor,
/// then a single trunc. Keeps `level × level_factor` milliscale until that trunc
/// so fractional factor / verse products are not floored away early.
fn rad_dose_hp(
    capped_level: u16,
    level_factor: u16,
    verse: i32,
    veteran_armor: VeteranRate,
    crate_armor_1000: u16,
) -> i32 {
    if capped_level == 0 || level_factor == 0 || verse <= 0 {
        return 0;
    }
    // Only modified armor needs the wider product. Keep the full fractional
    // damage through both denominators even with modded values.
    let raw = i64::from(capped_level) * i64::from(level_factor) * i64::from(verse);
    if (veteran_armor.parts() <= 0 || veteran_armor == VeteranRate::ONE) && crate_armor_1000 == 1000 {
        return (raw / 1_000_000).min(i64::from(i32::MAX)) as i32;
    }
    let veteran = if veteran_armor.parts() > 0 { veteran_armor.parts() } else { VeteranRate::SCALE };
    let denom = 1_000 * i128::from(veteran) * i128::from(crate_armor_1000.max(1));
    ((i128::from(raw) * i128::from(VeteranRate::SCALE)) / denom).min(i128::from(i32::MAX)) as i32
}

/// Coalesce sorted pending rows with the same key (sum, clamp).
fn coalesce_pending(pending: &mut Vec<RadLevel>) {
    if pending.len() <= 1 {
        return;
    }
    let mut w = 0usize;
    for r in 1..pending.len() {
        if pending[r].key == pending[w].key {
            pending[w].level = pending[w]
                .level
                .saturating_add(pending[r].level);
        } else {
            w += 1;
            pending[w] = pending[r];
        }
    }
    pending.truncate(w + 1);
}

impl Battle {
    /// Bind `[Radiation]` knobs used by site damage / decay / deploy cooldown.
    pub fn set_radiation_rules(&mut self, rules: RadiationRules) {
        self.field.radiation.set_rules(rules);
    }

    /// Bind map `RadSiteWarhead` verses (millipercent) and `Radiation` flag.
    ///
    /// Bind site-warhead verses (millipercent) and `Radiation` flag for cell doses.
    ///
    /// Each dose scales by armor index, then veteran STRONGER and crate armor,
    /// truncating once. ImmuneToRadiation skips when `radiation` is set.
    pub fn set_rad_site_warhead(&mut self, verses: [i32; 11], radiation: bool) {
        self.field.radiation.set_site_warhead(verses, radiation);
    }

    /// Mark a living unit as immune / susceptible to radiation.
    pub fn field_set_rad_immune(&mut self, id: u32, immune: bool) -> bool {
        if self.index_of(id).is_none() {
            return false;
        }
        self.field.radiation.set_immune(id, immune);
        true
    }

    /// Bind area-fire radiation deploy knobs (Deployer + DeployFire + AreaFire).
    /// Does not toggle deploy; call after unit configure. Rejects zero level/radius_256.
    ///
    /// The integer helper accepts whole cells. `undeploy_delay` 0 keeps
    /// the unit deployed until toggle / leave / death.
    pub fn configure_rad_deploy(
        &mut self,
        id: u32,
        level: u16,
        radius: u8,
        fire_once: bool,
        undeploy_delay: u16,
    ) -> bool {
        self.configure_rad_deploy_256(
            id,
            level,
            u16::from(radius) * 256,
            fire_once,
            undeploy_delay,
        )
    }

    pub fn configure_rad_deploy_256(
        &mut self,
        id: u32,
        level: u16,
        radius_256: u16,
        fire_once: bool,
        undeploy_delay: u16,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        self.field.radiation.configure_deployer(
            id,
            RadDeployBind {
                level,
                radius_256,
                fire_once,
                undeploy_delay,
            },
        )
    }

    /// True when the unit has a bound area-fire radiation deploy profile.
    pub fn has_rad_deploy(&self, id: u32) -> bool {
        self.field.radiation.has_deployer(id)
    }

    /// Create or reinforce a radiation site (warhead / deployer).
    pub fn create_rad_site(&mut self, x: i32, y: i32, rad_level: u16, radius: u8) -> bool {
        self.create_rad_site_256(x, y, rad_level, u16::from(radius) * 256)
    }

    pub fn create_rad_site_256(&mut self, x: i32, y: i32, rad_level: u16, radius_256: u16) -> bool {
        if !self.in_bounds(x, y) || rad_level == 0 || radius_256 == 0 {
            return false;
        }
        self.field
            .radiation
            .create_site(x, y, rad_level, radius_256)
    }

    pub fn radiation_revision(&self) -> u64 {
        self.field.radiation.revision
    }

    pub fn radiation_active(&self) -> bool {
        !self.field.radiation.levels.is_empty()
    }

    /// Current densified level at a cell (`0` if clean).
    pub fn rad_level_at(&self, x: i32, y: i32) -> u16 {
        self.field.radiation.level_at(x, y)
    }

    /// Epicenter level at a cell (`0` if no site).
    pub fn rad_site_level_at(&self, x: i32, y: i32) -> u16 {
        self.field.radiation.site_level_at(x, y)
    }

    /// Advance radiation clocks: deploy pulses, damage, then decay. Safe when empty (O(1)).
    ///
    /// First armed tick only stores `delay − 1` (no dose / decay that frame). Dose
    /// fires when the counter is already `0`, then reloads to the full delay.
    pub(super) fn tick_radiation(&mut self) {
        self.tick_rad_deployers();
        if self.field.radiation.levels.is_empty() && self.field.radiation.sites.is_empty() {
            return;
        }
        let delay = self.field.radiation.rules.application_delay;
        match self.field.radiation.next_damage {
            None => {
                self.field.radiation.next_damage = Some(delay.saturating_sub(1));
            }
            Some(0) => {
                self.apply_radiation_damage();
                self.field.radiation.next_damage = Some(delay);
            }
            Some(n) => {
                self.field.radiation.next_damage = Some(n.saturating_sub(1));
            }
        }

        let level_delay = self.field.radiation.rules.level_delay.max(1);
        let multiple = self.field.radiation.rules.duration_multiple.max(1);
        let decay_amount = (u32::from(level_delay) + u32::from(multiple) - 1) / u32::from(multiple);
        let decay_amount = decay_amount.min(u32::from(u16::MAX)) as u16;
        match self.field.radiation.next_decay {
            None => {
                if !self.field.radiation.sites.is_empty() {
                    self.field.radiation.next_decay = Some(level_delay.saturating_sub(1));
                }
            }
            Some(0) => {
                self.field.radiation.apply_decay(decay_amount.max(1));
                // Reload only while densified cells remain (baseline size gate).
                if !self.field.radiation.levels.is_empty() {
                    self.field.radiation.next_decay = Some(level_delay);
                }
            }
            Some(n) => {
                self.field.radiation.next_decay = Some(n.saturating_sub(1));
            }
        }
    }

    /// Exact-side owner gate for area-fire rad deploy toggle (allies are not owners).
    pub(in crate::battle) fn can_toggle_rad_deploy_for(&self, side: u8, i: usize) -> bool {
        let u = self.units[i];
        if u.hp <= 0 || u.side != side {
            return false;
        }
        if self.is_controlled(u.id) {
            return false;
        }
        self.field.radiation.has_deployer(u.id)
    }

    /// Toggle area-fire rad deploy for the owning side. Atomic; starts / stops site pulses.
    pub(in crate::battle) fn toggle_rad_deploy_for(&mut self, side: u8, id: u32) -> bool {
        if self.winner.is_some() {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if !self.can_toggle_rad_deploy_for(side, i) {
            return false;
        }
        self.cancel_boarding(&[id]);
        self.cancel_capture(&[id]);
        self.cancel_garrison(&[id]);
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if !self.can_toggle_rad_deploy_for(side, i) {
            return false;
        }
        self.agents[i].order = super::super::Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = super::super::maneuvers::Maneuver::None;
        self.set_rad_deployed_at(i, id, !self.field.radiation.is_deployed(id));
        true
    }

    /// Undeploy a rad deployer without clearing orders (move-site leave).
    pub(in crate::battle) fn leave_rad_deploy(&mut self, ui: usize) {
        let id = self.units[ui].id;
        if !self.field.radiation.is_deployed(id) {
            return;
        }
        self.set_rad_deployed_at(ui, id, false);
    }

    pub(in crate::battle) fn is_rad_deployed_unit(&self, id: u32) -> bool {
        self.field.radiation.is_deployed(id)
    }

    pub(in crate::battle) fn rad_deploy_switched_at(&self, id: u32) -> Option<u32> {
        self.field.radiation.deployer_switched_at(id)
    }

    fn set_rad_deployed_at(&mut self, ui: usize, id: u32, deployed: bool) {
        let Some(di) = self.field.radiation.deployer_index(id) else {
            return;
        };
        let tick = self.tick;
        let other_cool = self.agents[ui].cooldown;
        let row = &mut self.field.radiation.deployers[di];
        if row.deployed == deployed {
            return;
        }
        row.deployed = deployed;
        row.switched_at = Some(tick);
        if deployed {
            row.prep = DEPLOY_PREP_BASE.saturating_add(other_cool);
            row.fire_count = 0;
            row.auto_left = if row.undeploy_delay > 0 {
                Some(row.undeploy_delay)
            } else {
                None
            };
        } else {
            row.prep = 0;
            row.fire_count = 0;
            row.auto_left = None;
        }
        self.agents[ui].burst = Default::default();
        self.record_deployment(ui, crate::battle::DeploymentChange::Stance(deployed));
    }

    fn tick_rad_deployers(&mut self) {
        if self.field.radiation.deployers.is_empty() || self.winner.is_some() {
            return;
        }
        // Keep the deployer table aligned with living units (sorted remove, no swap).
        let mut di = 0;
        while di < self.field.radiation.deployers.len() {
            let id = self.field.radiation.deployers[di].id;
            let Some(ui) = self.index_of(id) else {
                // A passenger is temporarily absent from the ground roster.
                // Permanent removal already releases bindings in field_forget.
                di += 1;
                continue;
            };
            if self.units[ui].hp <= 0 {
                self.field.radiation.forget_unit(id);
                continue;
            }
            if !self.field.radiation.deployers[di].deployed {
                di += 1;
                continue;
            }

            // Auto-undeploy when the timer elapses outside an in-progress fire-up.
            if let Some(left) = self.field.radiation.deployers[di].auto_left {
                let next = left.saturating_sub(1);
                if next == 0 {
                    self.field.radiation.deployers[di].auto_left = None;
                    // Only retract while idle / preparing (baseline gate).
                    if self.field.radiation.deployers[di].prep > 0
                        || self.field.radiation.deployers[di].fire_count == 0
                        || !self.field.radiation.deployers[di].fire_once
                    {
                        self.set_rad_deployed_at(ui, id, false);
                        di += 1;
                        continue;
                    }
                } else {
                    self.field.radiation.deployers[di].auto_left = Some(next);
                }
            }

            let fire_once = self.field.radiation.deployers[di].fire_once;
            let fire_count = self.field.radiation.deployers[di].fire_count;
            if fire_once && fire_count > 0 {
                // Weapon spent; stay deployed until toggle / leave / auto.
                di += 1;
                continue;
            }

            if self.field.radiation.deployers[di].prep > 0 {
                self.field.radiation.deployers[di].prep -= 1;
                di += 1;
                continue;
            }

            let level = self.field.radiation.deployers[di].level;
            let radius_256 = self.field.radiation.deployers[di].radius_256;
            let x = self.units[ui].x;
            let y = self.units[ui].y;
            let site = self.field.radiation.site_level_at(x, y);
            let cool = self
                .field
                .radiation
                .deploy_fire_cooldown(site, level, fire_count);
            if cool > 0 {
                di += 1;
                continue;
            }
            let _ = self.create_rad_site_256(x, y, level, radius_256);
            self.field.radiation.deployers[di].fire_count = fire_count.saturating_add(1);
            di += 1;
        }
    }

    fn apply_radiation_damage(&mut self) {
        if self.winner.is_some() || self.field.radiation.levels.is_empty() {
            return;
        }
        // Levels are not mutated here — only unit HP — so index walk is safe.
        // Per cell: occupancy (ground + covered stack), never a full-army rescan.
        let n = self.field.radiation.levels.len();
        let site_radiation = self.field.radiation.site_radiation;
        let site_verses = self.field.radiation.site_verses;
        for i in 0..n {
            let key = self.field.radiation.levels[i].key;
            let level = self.field.radiation.levels[i].level;
            let Some((x, y)) = unpack_xy(key) else {
                continue;
            };
            let capped = level.min(self.field.radiation.rules.level_max);
            let factor = self.field.radiation.rules.level_factor;
            // Do not floor level×factor here — verse / veteran / crate may still
            // produce a positive trunc when the raw probe is zero.
            if capped == 0 || factor == 0 {
                continue;
            }
            let mut victims = core::mem::take(&mut self.field.radiation.scratch);
            self.collect_ground_at_cell(x, y, &mut victims);
            // Ground technos only: buildings are not units; air / fly stay off the
            // ground layer. Paradrop-high infantry never occupy ground marks.
            let mut w = 0;
            while w < victims.len() {
                let id = victims[w];
                let keep = self.index_of(id).is_some_and(|ui| {
                    let u = self.units[ui];
                    u.hp > 0
                        && u.kind != KIND_BASE
                        && u.x == x
                        && u.y == y
                        && self
                            .agents
                            .get(ui)
                            .is_some_and(|a| a.mobility != MOBILITY_FLY)
                });
                if keep {
                    w += 1;
                } else {
                    victims.swap_remove(w);
                }
            }
            victims.sort_unstable();
            // Each level has a unique cell key and each unit has one anchor.
            // Only duplicate occupancy marks in this cell can repeat a dose.
            victims.dedup();
            for &id in &victims {
                if site_radiation && self.field.radiation.is_immune(id) {
                    continue;
                }
                let Some(ui) = self.index_of(id) else {
                    continue;
                };
                let armor = self.agents[ui]
                    .spec
                    .map(|s| usize::from(s.armor.min(10)))
                    .unwrap_or(0);
                let verse = site_verses.get(armor).copied().unwrap_or(1000).max(0);
                let vet = self.veteran_mult_at(ui, crate::battle::AbilityBits::STRONGER);
                let crate_armor = self.abilities.rows.get(ui).map_or(1000, |row| row.crate_bonus.armor_1000);
                let applied = rad_dose_hp(capped, factor, verse, vet, crate_armor);
                if applied <= 0 {
                    continue;
                }
                // Source-free DoT through the shared HP / wound / destroy pipeline.
                // Modifiers already applied once above — do not re-verse here.
                let dealt = self.power_damage(id, applied, 0, 0, true);
                if dealt > 0 && self.units[ui].hp <= 0 {
                    self.combat_fell(ui, self.site_death);
                }
            }
            self.field.radiation.scratch = victims;
        }
        self.field.radiation.scratch.clear();
    }
}

fn pack_xy(x: i32, y: i32) -> u32 {
    let xx = (x + 32_768) as u32;
    let yy = (y + 32_768) as u32;
    (yy << 16) | (xx & 0xffff)
}

fn unpack_xy(key: u32) -> Option<(i32, i32)> {
    let x = (key & 0xffff) as i32 - 32_768;
    let y = ((key >> 16) & 0xffff) as i32 - 32_768;
    Some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        AbilityBits, AbilityGlobals, KIND_BASE, KIND_INFANTRY, KIND_TANK, PowerupKind, VeteranRate,
        SIDE_ENEMY, SIDE_PLAYER, Unit, UnitAbilityBind, UnitSpec, VeteranLevel,
        default_hp,
    };
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    #[test]
    fn fractional_spread_is_not_rounded_up_to_an_extra_ring() {
        let mut rad = Radiation::default();
        assert!(rad.create_site(10, 10, 500, 640));
        assert_eq!(rad.level_at(11, 10), 300);
        assert_eq!(rad.level_at(12, 10), 100);
        assert_eq!(rad.level_at(12, 11), 53);
        assert_eq!(rad.level_at(12, 12), 0);
        rad.apply_decay(100);
        assert_eq!(rad.level_at(12, 10), 80);
    }

    #[test]
    fn radial_gradient_matches_the_distance_to_the_source_and_fades() {
        let mut rad = Radiation::default();
        assert!(rad.create_site(66, 66, 500, 10 * 256));
        assert_eq!(rad.level_at(66, 66), 500);
        assert_eq!(rad.level_at(69, 70), 250);
        assert_eq!(rad.level_at(67, 67), 430);
        assert_eq!(rad.level_at(74, 74), 0);
        assert_eq!(rad.level_at(76, 66), 0);
        let revision = rad.revision;
        assert!(!rad.create_site(66, 66, 200, 10 * 256));
        assert_eq!(rad.revision, revision);
        rad.apply_decay(90);
        assert_eq!(rad.level_at(69, 70), 205);
        assert_ne!(rad.revision, revision);
        rad.apply_decay(410);
        assert!(rad.levels.is_empty());
    }

    #[test]
    fn overlapping_sites_store_the_sum_and_apply_the_rules_limit_only_to_damage() {
        let mut b = Battle::new(4, 1, vec![], open_map(4, 1));
        b.set_radiation_rules(RadiationRules {
            level_max: 1500,
            level_factor: 1000,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 0, 1200, 2));
        assert!(b.create_rad_site(2, 0, 1200, 2));
        let level = b.rad_level_at(1, 0);
        assert_eq!(level, 1800);
        assert_eq!(b.field.radiation.cell_damage(level), 1500);
    }

    #[test]
    fn level_factor_milliscale_applies_fractional_damage() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            ],
            open_map(6, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 200, // 0.2
            level_max: 500,
            level_delay: 90,
            duration_multiple: 1,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(2, 2, 100, 1));
        assert!(b.radiation_active());
        assert_eq!(b.field.radiation.cell_damage(100), 20);
        assert_eq!(b.field.radiation.cell_damage(3), 0, "floor(3*0.2)=0");
        assert_eq!(b.field.radiation.cell_damage(5), 1);

        // create leaves clocks unarmed; first tick stores delay−1 (=0), second applies.
        b.tick_field();
        assert_eq!(
            b.units[b.index_of(2).unwrap()].hp,
            default_hp(KIND_INFANTRY),
            "arming tick must not dose"
        );
        b.tick_field();
        let hp = b.units[b.index_of(2).unwrap()].hp;
        assert!(hp < default_hp(KIND_INFANTRY));
        assert_eq!(default_hp(KIND_INFANTRY) - hp, 20);
        assert!(b.radiation_active());
    }

    #[test]
    fn application_delay_zero_repeats_dose_each_tick() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        assert!(b.winner().is_none());
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 200,
            level_max: 500,
            level_delay: 90,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 1, 100, 1));
        b.tick_field(); // arm
        assert_eq!(
            b.units[b.index_of(1).unwrap()].hp,
            default_hp(KIND_INFANTRY)
        );
        b.tick_field(); // first dose
        let after_one = b.units[b.index_of(1).unwrap()].hp;
        assert_eq!(default_hp(KIND_INFANTRY) - after_one, 20);
        b.tick_field(); // second dose
        let after_two = b.units[b.index_of(1).unwrap()].hp;
        assert_eq!(
            after_one - after_two,
            20,
            "delay 0 reapplies full milliscale dose every tick after arm"
        );
    }

    #[test]
    fn radiation_records_only_lethal_infantry_doses_before_culling() {
        use crate::battle::CombatVisualKind;
        let mut b = Battle::new(
            6, 6,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 5, 5),
            ],
            open_map(6, 6),
        );
        b.set_site_death(7);
        b.set_radiation_rules(RadiationRules {
            application_delay: 1,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.field_set_rad_immune(2, true));
        assert!(b.create_rad_site(1, 1, 500, 3));
        b.tick_field();
        assert!(b.combat_visuals().is_empty());
        b.tick_field();
        let events = b.combat_visuals();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, CombatVisualKind::InfantryDeath(7));
        assert_eq!((events[0].target, events[0].x, events[0].y), (1, 1, 1));
        assert!(b.units[b.index_of(2).unwrap()].hp > 0);
        b.tick_field();
        assert_eq!(b.combat_visuals().len(), 1);
    }

    #[test]
    fn first_damage_and_decay_wait_full_delay_after_arming_tick() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 3,
            level_delay: 3,
            duration_multiple: 1,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 1, 30, 1));
        let start = default_hp(KIND_INFANTRY);
        // Tick 1 arms damage/decay to delay−1 (=2). No dose / decay.
        b.tick_field();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, start);
        assert_eq!(b.rad_site_level_at(1, 1), 30);
        // Ticks 2–3 countdown 2→1→0.
        b.tick_field();
        b.tick_field();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, start);
        assert_eq!(b.rad_site_level_at(1, 1), 30);
        // Tick 4: counter already 0 → first dose and first decay together.
        b.tick_field();
        let after = b.units[b.index_of(1).unwrap()].hp;
        assert_eq!(
            start - after,
            30,
            "first dose on the post-arm delay boundary"
        );
        assert_eq!(
            b.rad_site_level_at(1, 1),
            27,
            "first decay subtracts ceil(level_delay/duration)=3"
        );
    }

    #[test]
    fn damage_periods_repeat_across_multiple_rounds() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 2,
            level_delay: 90,
            duration_multiple: 1,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 1, 10, 1));
        let mut hp = default_hp(KIND_INFANTRY);
        // Arm on tick 0 → counter 1; countdown tick 1 → 0; dose on ticks 2, 5, 8
        // (full delay reload between rounds).
        let mut doses = 0u32;
        for t in 0..9 {
            b.tick_field();
            let now = b.units[b.index_of(1).unwrap()].hp;
            if now < hp {
                assert_eq!(hp - now, 10);
                doses += 1;
                assert!(t == 2 || t == 5 || t == 8, "dose on unexpected tick {t}");
                hp = now;
            }
        }
        assert_eq!(doses, 3, "three dose rounds across the window");
    }

    #[test]
    fn dense_coverage_past_soft_reserves_keeps_superposition_after_decay() {
        let mut rad = Radiation::default();
        // More than SITE_RESERVE epicenters must all stick (no hard 512 reject).
        let n = SITE_RESERVE + 64;
        for i in 0..n {
            let x = (i as i32) * 3;
            let y = 0;
            assert!(
                rad.create_site(x, y, 40, 1 * 256),
                "site {i} must not be rejected past the soft reserve"
            );
        }
        assert_eq!(rad.site_count(), n);
        let last_x = ((n - 1) as i32) * 3;
        assert_eq!(rad.level_at(last_x, 0), 40);

        // Wide disk densifies past LEVEL_RESERVE without dropping the rim.
        assert!(rad.create_site(0, 200, 100, 55 * 256));
        assert!(
            rad.levels.len() > LEVEL_RESERVE,
            "densified rows must grow past the soft level reserve"
        );
        assert_eq!(rad.level_at(0, 200), 100);
        // Rim cell at distance 54 (< 55) must remain after the soft-cap crossing.
        assert!(rad.level_at(54, 200) > 0, "rim must not be truncated");

        // Overlapping reinforce: delta merge, then decay rebuild keeps stacked disks.
        assert!(rad.create_site(0, 0, 80, 2 * 256));
        assert!(rad.create_site(2, 0, 80, 2 * 256));
        let mid = rad.level_at(1, 0);
        assert!(mid > 40, "shared cell must stack both disks");
        rad.apply_decay(10);
        // Remaining epicenters 70/70 with r=2 → cell (1,0) = 35+35.
        assert_eq!(rad.level_at(1, 0), 70);
        assert_eq!(
            rad.level_at(last_x, 0),
            30,
            "far site fades by the same amount"
        );
        assert_eq!(
            rad.level_at(0, 200),
            90,
            "wide site survives rebuild past the soft reserve"
        );
    }

    #[test]
    fn rad_deploy_pulses_site_and_retract_stops_reinforce() {
        let mut b = Battle::new(
            8,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
                u(9, SIDE_ENEMY, KIND_TANK, 7, 5),
            ],
            open_map(8, 6),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 15,
            duration_multiple: 2,
            level_delay: 10,
            level_factor: 200,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.configure_rad_deploy(1, 100, 2, false, 0));
        assert!(b.has_rad_deploy(1));
        assert!(!b.is_rad_deployed_unit(1));
        assert!(b.toggle_rad_deploy_for(SIDE_PLAYER, 1));
        assert!(b.is_rad_deployed_unit(1));

        // Prep = 15; advance past it.
        for _ in 0..16 {
            b.tick_field();
        }
        assert!(b.rad_site_level_at(3, 3) >= 100);
        let after_first = b.rad_site_level_at(3, 3);

        // Cooldown should block immediate re-fire while site is fresh.
        b.tick_field();
        assert_eq!(b.rad_site_level_at(3, 3), after_first);

        // Retract: pulses stop; natural decay still runs.
        assert!(b.toggle_rad_deploy_for(SIDE_PLAYER, 1));
        assert!(!b.is_rad_deployed_unit(1));
        for _ in 0..20 {
            b.tick_field();
        }
        // Site may decay but must not be reinforced above the post-retract peak.
        assert!(b.rad_site_level_at(3, 3) <= after_first);
    }

    #[test]
    fn rad_immune_skips_damage_and_deploy_cooldown_credits_second_pulse() {
        let mut rad = Radiation::default();
        rad.rules.duration_multiple = 2;
        rad.rules.level_delay = 10;
        // First reinforce (fire_count 0): full cooldown from site.
        assert_eq!(rad.deploy_fire_cooldown(100, 100, 0), 100 * 2 - 10);
        // Second pulse gets 25% of weapon duration credited.
        let base = 100 * 2 - 10;
        let credit = (2 * 100) / 4;
        assert_eq!(rad.deploy_fire_cooldown(100, 100, 1), base - credit);
        assert_eq!(rad.deploy_fire_cooldown(0, 100, 0), 0);

        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        assert!(b.winner().is_none());
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.field_set_rad_immune(1, true));
        assert!(b.create_rad_site(1, 1, 50, 1));
        // delay 0: arm on first tick, dose on second — immune must still be full HP.
        b.tick_field();
        b.tick_field();
        assert_eq!(
            b.units[b.index_of(1).unwrap()].hp,
            default_hp(KIND_INFANTRY),
            "immune unit must not take rad damage"
        );
        assert!(b.radiation_active());
    }

    #[test]
    fn site_warhead_verses_scale_and_zero_skips_without_negative_hp() {
        use crate::battle::UnitSpec;

        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
                u(3, SIDE_ENEMY, KIND_BASE, 3, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        // Classic-like RadSite: none/flak/plate full, light 50%, heavy 10%, wood 0%.
        let mut verses = [1000i32; 11];
        verses[3] = 500;
        verses[5] = 100;
        verses[6] = 0;
        b.set_rad_site_warhead(verses, true);
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: default_hp(KIND_INFANTRY),
                targets: 1,
                range_256: 256,
                damage: 0,
                rof: 15,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure(
            2,
            UnitSpec {
                max_hp: default_hp(KIND_TANK),
                targets: 1,
                range_256: 256,
                damage: 0,
                rof: 15,
                speed: 4,
                armor: 5, // heavy → 10%
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.configure(
            3,
            UnitSpec {
                max_hp: default_hp(KIND_BASE),
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 0,
                armor: 6, // wood → 0% even if buildings were eligible
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.create_rad_site(1, 1, 100, 1));
        assert!(b.create_rad_site(2, 1, 100, 1));
        assert!(b.create_rad_site(3, 1, 100, 1));
        b.tick_field(); // arm
        b.tick_field(); // dose
        let inf = b.units[b.index_of(1).unwrap()].hp;
        let tank = b.units[b.index_of(2).unwrap()].hp;
        let base = b.units[b.index_of(3).unwrap()].hp;
        assert_eq!(default_hp(KIND_INFANTRY) - inf, 100, "none armor full dose");
        assert_eq!(default_hp(KIND_TANK) - tank, 10, "heavy armor 10% verse");
        assert_eq!(
            base,
            default_hp(KIND_BASE),
            "buildings are not radiation units"
        );
        assert!(inf >= 0 && tank >= 0 && base >= 0);

        // Overdose must clamp at 0 (no negative) and fire once per pass.
        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = 30;
        b.tick_field(); // delay 0 reloads then next tick doses
        b.tick_field();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, 0);
    }

    #[test]
    fn overlapping_cells_dose_each_unit_once_per_pass() {
        let mut b = Battle::new(
            5,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 4, 3),
            ],
            open_map(5, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        // Two overlapping epicenters: cell (2,2) is densified by both, but the
        // occupant must only take one dose in a single application pass.
        assert!(b.create_rad_site(2, 2, 40, 2));
        assert!(b.create_rad_site(3, 2, 40, 2));
        let level = b.rad_level_at(2, 2);
        assert!(level >= 40, "stacked densify raises the cell level");
        b.tick_field();
        b.tick_field();
        let lost = default_hp(KIND_INFANTRY) - b.units[b.index_of(1).unwrap()].hp;
        assert_eq!(
            lost,
            i32::from(b.field.radiation.cell_damage(level)),
            "one pass → one dose at the stacked cell level"
        );
    }

    #[test]
    fn deployer_bind_grows_past_soft_reserve_with_forget_and_rebind() {
        let mut rad = Radiation::default();
        let bind = RadDeployBind {
            level: 40,
            radius_256: 256,
            fire_once: false,
            undeploy_delay: 0,
        };
        let n = DEPLOYER_RESERVE as u32 + 1;
        for id in 1..=n {
            assert!(
                rad.configure_deployer(id, bind),
                "living deployer {id} must bind past the soft reserve"
            );
        }
        assert_eq!(rad.deployers.len(), n as usize);
        assert!(rad.has_deployer(n));

        // Repeat bind refreshes knobs without dropping live state.
        assert!(rad.configure_deployer(
            1,
            RadDeployBind {
                level: 90,
                radius_256: 512,
                fire_once: true,
                undeploy_delay: 7,
            },
        ));
        let row = &rad.deployers[rad.deployer_index(1).unwrap()];
        assert_eq!(row.level, 90);
        assert_eq!(row.radius_256, 512);
        assert!(row.fire_once);
        assert_eq!(row.undeploy_delay, 7);
        assert!(!row.deployed);

        // Undo drops the row; a later bind re-enters the sorted table.
        rad.forget_unit(1);
        assert!(!rad.has_deployer(1));
        assert_eq!(rad.deployers.len(), (n - 1) as usize);
        assert!(rad.configure_deployer(1, bind));
        assert!(rad.has_deployer(1));
        assert_eq!(rad.deployers.len(), n as usize);
        // Sorted invariant after remove + re-insert.
        for w in 1..rad.deployers.len() {
            assert!(rad.deployers[w - 1].id < rad.deployers[w].id);
        }
    }

    #[test]
    fn dead_deployer_is_pruned_so_registry_matches_living_units() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 2),
                u(9, SIDE_ENEMY, KIND_TANK, 5, 3),
            ],
            open_map(6, 4),
        );
        assert!(b.configure_rad_deploy(1, 50, 1, false, 0));
        assert!(b.configure_rad_deploy(2, 50, 1, false, 0));
        assert!(b.has_rad_deploy(1));
        assert!(b.has_rad_deploy(2));

        let ui = b.index_of(1).unwrap();
        b.units[ui].hp = 0;
        b.tick_field();
        assert!(
            !b.has_rad_deploy(1),
            "dead unit must leave the deployer registry"
        );
        assert!(b.has_rad_deploy(2), "living peer must stay bound");
    }

    #[test]
    fn last_source_pauses_dose_but_restarts_decay() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 5,
            level_delay: 90,
            duration_multiple: 1,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 1, 3, 1));
        // Pause after part of the interval has elapsed.
        b.tick_field(); // arm → 4
        b.tick_field(); // → 3
        b.tick_field(); // → 2
        assert!(b.field.radiation.next_damage.is_some());

        // Decay the only site away (amount 3 clears level 3).
        b.field.radiation.apply_decay(3);
        assert!(b.field.radiation.sites.is_empty());
        assert!(b.field.radiation.levels.is_empty());
        assert_eq!(b.field.radiation.next_damage, Some(2));
        assert!(b.field.radiation.next_decay.is_none());
        for _ in 0..10 { b.tick_field(); }
        assert_eq!(b.field.radiation.next_damage, Some(2));

        assert!(b.create_rad_site(1, 1, 20, 1));
        let start = default_hp(KIND_INFANTRY);
        b.tick_field();
        assert_eq!(b.field.radiation.next_decay, Some(89));
        assert_eq!(b.field.radiation.next_damage, Some(1));
        b.tick_field();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, start);
        b.tick_field();
        assert_eq!(start - b.units[b.index_of(1).unwrap()].hp, 20);
    }

    #[test]
    fn passenger_keeps_radiation_binding_and_immunity_after_unload() {
        let mut b = Battle::new(6, 4, vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_TANK, 5, 3),
        ], open_map(6, 4));
        assert!(b.configure_rad_deploy(1, 50, 2, false, 0));
        assert!(b.field_set_rad_immune(1, true));
        assert!(b.board(&[(1, 1)], 2, 5, 1));
        b.tick_field();
        assert!(b.unload(2));
        assert!(b.field.radiation.is_immune(1));
        assert!(b.toggle_rad_deploy_for(SIDE_PLAYER, 1));
    }

    #[test]
    fn multi_source_keeps_clocks_until_final_site_and_deploy_refires_after_decay() {
        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
                u(9, SIDE_ENEMY, KIND_INFANTRY, 6, 2),
            ],
            open_map(8, 4),
        );
        b.set_radiation_rules(RadiationRules {
            application_delay: 4,
            level_delay: 1,
            duration_multiple: 1,
            level_factor: 200,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.create_rad_site(1, 1, 8, 1));
        assert!(b.create_rad_site(3, 1, 8, 1));
        b.tick_field(); // arm both clocks
        assert!(b.field.radiation.next_damage.is_some());
        assert!(b.field.radiation.next_decay.is_some());

        // Remove only one epicenter; clocks must stay armed while a sibling lives.
        if let Some(i) = b
            .field
            .radiation
            .sites
            .iter()
            .position(|s| s.x == 1 && s.y == 1)
        {
            b.field.radiation.sites.remove(i);
            b.field.radiation.rebuild_levels();
        }
        assert_eq!(b.field.radiation.site_count(), 1);
        b.tick_field();
        assert!(
            b.field.radiation.next_damage.is_some(),
            "damage interval continues while a source remains"
        );

        // Clear the last source → pause; deploy pulse must be able to emit again.
        b.field.radiation.apply_decay(8);
        assert!(b.field.radiation.sites.is_empty());
        assert_eq!(b.field.radiation.next_damage, Some(2));

        assert!(b.configure_rad_deploy(1, 30, 1, false, 0));
        assert!(b.toggle_rad_deploy_for(SIDE_PLAYER, 1));
        // Prep = 15; advance past it so the first pulse lands on an empty cell.
        for _ in 0..16 {
            b.tick_field();
        }
        assert!(b.rad_site_level_at(2, 1) >= 30);
        let after_first = b.rad_site_level_at(2, 1);

        // Force the site fully away; cooldown becomes 0 and a non-fire-once deployer refires.
        while b.rad_site_level_at(2, 1) > 0 {
            b.field.radiation.apply_decay(after_first.max(1));
        }
        assert_eq!(b.field.radiation.next_damage, Some(1));
        // One tick to pulse again (prep already 0, site level 0 → no cooldown).
        b.tick_field();
        assert!(
            b.rad_site_level_at(2, 1) >= 30,
            "deployer must re-emit after the prior site fully decayed"
        );
        assert_eq!(b.field.radiation.next_damage, Some(0));
    }

    #[test]
    fn dose_keeps_fraction_until_verses_veteran_and_crate() {
        // Early floor(7×0.2)=1 then ×1.5 → 1; shared trunc yields 2.
        assert_eq!(rad_dose_hp(7, 200, 1500, VeteranRate::ONE, 1000), 2);
        assert_eq!(
            rad_dose_hp(7, 200, 1000, VeteranRate::ONE, 1000),
            1,
            "plain milliscale still floors once"
        );
        // 20 × 0.5 / 1.5 / 1.5 → trunc 4.
        let vet = VeteranRate::from_parts(1_500_000_000);
        assert_eq!(rad_dose_hp(100, 200, 500, vet, 1500), 4);
        // Zero verse / factor / level skip without negative.
        assert_eq!(rad_dose_hp(100, 200, 0, VeteranRate::ONE, 1000), 0);
        assert_eq!(rad_dose_hp(0, 200, 1000, VeteranRate::ONE, 1000), 0);
        // Probe may be 0 while a high verse still deals 1 after shared trunc.
        assert_eq!(rad_dose_hp(3, 200, 1000, VeteranRate::ONE, 1000), 0);
        assert_eq!(rad_dose_hp(3, 200, 2000, VeteranRate::ONE, 1000), 1);
    }

    #[test]
    fn live_dose_applies_armor_veteran_crate_once_after_decay() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 5, 3),
            ],
            open_map(6, 4),
        );
        let mut abilities = AbilityGlobals::default();
        abilities.veteran.armor = VeteranRate::from_parts(1_500_000_000);
        b.set_ability_globals(abilities);
        let mut verses = [1000i32; 11];
        verses[0] = 1500;
        b.set_rad_site_warhead(verses, true);
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 200,
            level_max: 500,
            level_delay: 90,
            ..RadiationRules::default()
        });
        for id in [1u32, 2, 3] {
            assert!(b.configure(
                id,
                UnitSpec {
                    max_hp: default_hp(KIND_INFANTRY),
                    targets: 1,
                    range_256: 256,
                    damage: 0,
                    rof: 15,
                    speed: 4,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None,
                },
            ));
        }
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cost: 100,
                trainable: true,
                veteran_bits: AbilityBits::STRONGER,
                elite_bits: AbilityBits::STRONGER,
                initial_level: VeteranLevel::Veteran,
                ..UnitAbilityBind::default()
            },
        ));
        // Armor crate on an empty cell; move unit 3 onto it, then back to the site.
        assert!(b.field_spawn_crate(3, 2, PowerupKind::Armor, 1500, false, false));
        let ui3 = b.index_of(3).unwrap();
        b.units[ui3].x = 3;
        b.units[ui3].y = 2;
        b.rebuild_occupancy();
        assert_eq!(b.field_pickup_crate(3), Some(PowerupKind::Armor));
        assert_eq!(b.field_crate_bonuses(3).armor_1000, 1500);
        b.units[ui3].x = 3;
        b.units[ui3].y = 1;
        b.rebuild_occupancy();

        assert!(b.create_rad_site(1, 1, 7, 1));
        assert!(b.create_rad_site(2, 1, 7, 1));
        assert!(b.create_rad_site(3, 1, 7, 1));
        b.tick_field(); // arm
        b.tick_field(); // dose
        let start = default_hp(KIND_INFANTRY);
        assert_eq!(
            start - b.units[b.index_of(1).unwrap()].hp,
            2,
            "fractional factor×verse trunc once"
        );
        assert_eq!(
            start - b.units[b.index_of(2).unwrap()].hp,
            1,
            "STRONGER divides after verses"
        );
        assert_eq!(
            start - b.units[b.index_of(3).unwrap()].hp,
            1,
            "crate armor divides after verses"
        );

        // Decay then redose: lower cell level still uses the same modifier order.
        // delay 0 keeps next_damage armed at 0, so one field tick is one dose.
        b.field.radiation.apply_decay(2);
        assert_eq!(b.rad_level_at(1, 1), 5);
        let hp1 = b.units[b.index_of(1).unwrap()].hp;
        b.tick_field();
        assert_eq!(
            hp1 - b.units[b.index_of(1).unwrap()].hp,
            rad_dose_hp(5, 200, 1500, VeteranRate::ONE, 1000),
            "post-decay dose matches shared trunc"
        );

        // Immunity still skips entirely (no modifier path).
        assert!(b.field_set_rad_immune(1, true));
        let frozen = b.units[b.index_of(1).unwrap()].hp;
        b.tick_field();
        b.tick_field();
        assert_eq!(b.units[b.index_of(1).unwrap()].hp, frozen);
    }

    #[test]
    fn modifiers_are_not_double_applied_through_power_pipeline() {
        let mut b = Battle::new(
            4,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
                u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            ],
            open_map(4, 4),
        );
        let mut verses = [1000i32; 11];
        verses[0] = 500;
        b.set_rad_site_warhead(verses, true);
        b.set_radiation_rules(RadiationRules {
            application_delay: 0,
            level_factor: 1000,
            level_max: 500,
            ..RadiationRules::default()
        });
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: default_hp(KIND_INFANTRY),
                targets: 1,
                range_256: 256,
                damage: 0,
                rof: 15,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            },
        ));
        assert!(b.create_rad_site(1, 1, 100, 1));
        b.tick_field();
        b.tick_field();
        // 100 × 50% once → 50. Double-versing would yield 25.
        assert_eq!(
            default_hp(KIND_INFANTRY) - b.units[b.index_of(1).unwrap()].hp,
            50
        );
    }
}
