//! Progressive per-tick production billing for non-AI player queues.
//! Continuous charge: each tick pays min(balance, cost/T + prior fraction, unpaid).

/// Free (zero-cost) jobs complete after this many successful advances.
const FREE_TICKS: u32 = 54;

/// Explicit u32×u32 bound for fractional credits when a reduced common
/// denominator would exceed `u32::MAX` (extreme coprime T history).
/// Under-approximates only; never increases charge.
const FRAC_DENOM_CAP: u32 = u32::MAX;

/// Cumulative integer credits plus exact fractional remainder (numerator / denom).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Billing {
    paid: u32,
    /// Fractional credit numerator; value is `rem / denom` credits when `denom > 0`.
    rem: u32,
    /// Denominator for `rem`. Zero means no active fraction.
    /// Kept as the rate (or LCM) denom when it fits `FRAC_DENOM_CAP` so same-T
    /// advances reuse it; GCD reduction happens only on overflow of that cap.
    denom: u32,
    /// Elapsed advances for zero-cost jobs.
    free_ticks: u32,
}

impl Billing {
    /// Integer credits already charged for the current job (cancel refunds this only).
    pub(super) fn paid(&self) -> u32 {
        self.paid
    }

    /// True once the job is fully paid, or a free job has run `FREE_TICKS` advances.
    pub(super) fn ready(&self, cost: u32) -> bool {
        if cost == 0 {
            self.free_ticks >= FREE_TICKS
        } else {
            self.paid >= cost
        }
    }

    /// One sim tick of charging. Returns credits to deduct (never above `balance`).
    ///
    /// `charge_ticks` is T from the build-rate path. Zero T is a no-op for paid jobs.
    /// Balance 0 freezes without accruing this tick's rate into the remainder.
    /// When balance clips a positive amount below the ideal rate, the remainder clears.
    /// Same T (or denom multiple of T) adds over the stored denom; other rate changes use LCM.
    pub(super) fn advance(&mut self, cost: u32, charge_ticks: u32, balance: u32) -> u32 {
        if cost == 0 {
            if self.free_ticks < FREE_TICKS {
                self.free_ticks = self.free_ticks.saturating_add(1);
            }
            return 0;
        }
        if self.paid >= cost {
            return 0;
        }
        if charge_ticks == 0 || balance == 0 {
            // Zero balance keeps the prior remainder; do not accrue cost/T this tick.
            return 0;
        }

        let t = charge_ticks;
        let unpaid = cost - self.paid;

        // Fast path: no fraction, or fraction already expressed over current T.
        if self.rem == 0 || self.denom == 0 || self.denom == t {
            let rem = if self.denom == t { self.rem } else { 0 };
            return self.finish_tick(
                cost,
                unpaid,
                balance,
                u128::from(cost) + u128::from(rem),
                u128::from(t),
            );
        }

        // Existing denom is a multiple of T: add over that denom (no LCM).
        if self.denom % t == 0 {
            let scale = u128::from(self.denom / t);
            let num = u128::from(self.rem) + u128::from(cost) * scale;
            return self.finish_tick(cost, unpaid, balance, num, u128::from(self.denom));
        }

        // Rate changed: cost/T + rem/denom via common denominator (exact in u128).
        let (num, den) = add_rate_fraction(cost, t, self.rem, self.denom);
        self.finish_tick(cost, unpaid, balance, num, den)
    }

    /// HUD ticks left from integer paid only: `ceil((cost − paid) · total / cost)`.
    /// Free jobs report remaining free ticks (ignore `total`). Never 0 while not ready.
    pub(super) fn remaining(&self, cost: u32, total: u32) -> u32 {
        if cost == 0 {
            return FREE_TICKS.saturating_sub(self.free_ticks);
        }
        if self.paid >= cost {
            return 0;
        }
        if total == 0 {
            return 1;
        }
        let unpaid = cost - self.paid;
        // ceil(unpaid * total / cost) in u128 — no saturating three-way mul.
        let ticks = div_ceil_u128(u128::from(unpaid) * u128::from(total), u128::from(cost));
        let ticks = ticks.min(u128::from(u32::MAX)) as u32;
        ticks.max(1)
    }

    /// Apply caps, pay floor(x), store frac(x); clear fraction on integer clip/complete.
    fn finish_tick(
        &mut self,
        cost: u32,
        unpaid: u32,
        balance: u32,
        rate_num: u128,
        rate_den: u128,
    ) -> u32 {
        if rate_den == 0 || rate_num == 0 {
            return 0;
        }
        // x = min(balance, unpaid, rate_num/rate_den) in rate_den units.
        // rate_den ≤ u32::MAX² on the LCM path, so u32×den fits u128.
        let unpaid_num = u128::from(unpaid) * rate_den;
        let bal_num = u128::from(balance) * rate_den;
        let x_num = rate_num.min(unpaid_num).min(bal_num);
        if x_num == 0 {
            return 0;
        }

        let charge = (x_num / rate_den) as u32;
        let new_rem = x_num % rate_den;
        // charge <= balance and <= unpaid by construction of x_num.
        self.paid = self.paid.saturating_add(charge);
        if self.paid >= cost {
            self.paid = cost;
            self.clear_frac();
        } else {
            self.set_frac_u128(new_rem, rate_den);
        }
        charge
    }

    fn clear_frac(&mut self) {
        self.rem = 0;
        self.denom = 0;
    }

    /// Store `rem/denom` as-is when `denom` fits in `FRAC_DENOM_CAP`.
    /// GCD-reduce only when the common denom overflows that limit; then under-approx to cap.
    fn set_frac_u128(&mut self, rem: u128, denom: u128) {
        if rem == 0 || denom == 0 {
            self.clear_frac();
            return;
        }
        let mut r = rem;
        let mut d = denom;
        let cap = u128::from(FRAC_DENOM_CAP);
        if d > cap {
            // Overflow path only: reduce first; if still too large, floor-scale (no overcharge).
            let g = gcd_u128(r, d);
            r /= g;
            d /= g;
            if d > cap {
                r = (r * cap) / d;
                d = cap;
                if r == 0 {
                    self.clear_frac();
                    return;
                }
            }
        }
        self.rem = r as u32;
        self.denom = d as u32;
    }
}

/// `cost/t + rem/denom` as a reduced-numerator / common-denominator pair in u128.
fn add_rate_fraction(cost: u32, t: u32, rem: u32, denom: u32) -> (u128, u128) {
    let d = u128::from(denom);
    let t128 = u128::from(t);
    let g = gcd_u128(d, t128);
    let d1 = d / g;
    let t1 = t128 / g;
    // (rem/denom + cost/t) = (rem*(t/g) + cost*(denom/g)) / (denom/g * t)
    let num = u128::from(rem) * t1 + u128::from(cost) * d1;
    let den = d1 * t128;
    (num, den)
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn div_ceil_u128(num: u128, den: u128) -> u128 {
    if den == 0 {
        return 0;
    }
    if num == 0 {
        return 0;
    }
    ((num - 1) / den) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_queue_balance_clip_and_thaw() {
        // T486 cost 800 + T108 cost 200, shared balance 2 → each 1, freeze, +3 → 2 then 1.
        let mut a = Billing::default();
        let mut b = Billing::default();
        let mut bal = 2u32;

        let d_a = a.advance(800, 486, bal);
        bal -= d_a;
        let d_b = b.advance(200, 108, bal);
        bal -= d_b;
        assert_eq!(d_a, 1);
        assert_eq!(d_b, 1);
        assert_eq!(bal, 0);
        assert_eq!(a.paid(), 1);
        assert_eq!(b.paid(), 1);

        assert_eq!(a.advance(800, 486, 0), 0);
        assert_eq!(b.advance(200, 108, 0), 0);
        assert_eq!(a.paid(), 1);
        assert_eq!(b.paid(), 1);

        bal = 3;
        let d_a2 = a.advance(800, 486, bal);
        bal -= d_a2;
        let d_b2 = b.advance(200, 108, bal);
        bal -= d_b2;
        assert_eq!(d_a2, 2);
        assert_eq!(d_b2, 1);
        assert_eq!(bal, 0);
        assert_eq!(a.paid(), 3);
        assert_eq!(b.paid(), 2);
    }

    #[test]
    fn cancel_refunds_only_paid() {
        let mut bill = Billing::default();
        let mut bal = 100u32;
        for _ in 0..3 {
            let d = bill.advance(800, 486, bal);
            bal -= d;
        }
        let refund = bill.paid();
        assert!(refund > 0);
        assert!(refund < 800);
        assert!(!bill.ready(800));
        // Caller refunds `paid` only; billing state is otherwise untouched here.
        assert_eq!(refund, bill.paid());
    }

    #[test]
    fn slowdown_rescales_remainder() {
        let mut bill = Billing::default();
        let d0 = bill.advance(200, 108, 1000);
        assert_eq!(d0, 1); // 200/108 → floor 1, rem 92/108
        assert_eq!(bill.paid(), 1);
        // Half speed: T doubles; rem scales 92 → 184 over 216.
        let d1 = bill.advance(200, 216, 1000);
        // desired = (200 + 184) / 216 = 384/216 = 1 + 168/216
        assert_eq!(d1, 1);
        assert_eq!(bill.paid(), 2);
        assert!(!bill.ready(200));
    }

    #[test]
    fn no_money_keeps_remainder() {
        let mut bill = Billing::default();
        assert_eq!(bill.advance(800, 486, 2), 1);
        let paid = bill.paid();
        assert_eq!(bill.advance(800, 486, 0), 0);
        assert_eq!(bill.advance(800, 486, 0), 0);
        assert_eq!(bill.paid(), paid);
        // Thaw continues from preserved fraction: (800+314)/486 → 2.
        assert_eq!(bill.advance(800, 486, 10), 2);
        assert_eq!(bill.paid(), paid + 2);
    }

    #[test]
    fn zero_cost_takes_fifty_four_ticks() {
        let mut bill = Billing::default();
        assert!(!bill.ready(0));
        assert_eq!(bill.remaining(0, 99), 54);
        for i in 0..53 {
            assert_eq!(bill.advance(0, 54, 0), 0);
            assert!(!bill.ready(0), "ready early at tick {i}");
            assert_eq!(bill.remaining(0, 99), 53 - i);
        }
        assert_eq!(bill.advance(0, 54, 0), 0);
        assert!(bill.ready(0));
        assert_eq!(bill.remaining(0, 99), 0);
        // Extra advances do not charge or unset ready.
        assert_eq!(bill.advance(0, 54, 999), 0);
        assert!(bill.ready(0));
        assert_eq!(bill.paid(), 0);
    }

    #[test]
    fn overflow_inputs_do_not_panic_or_overcharge() {
        // MAX/MAX/MAX → rate cost/T = 1; first tick pays 1, unpaid MAX-1, HUD MAX-1.
        let mut bill = Billing::default();
        assert_eq!(bill.advance(u32::MAX, u32::MAX, u32::MAX), 1);
        assert_eq!(bill.paid(), 1);
        assert!(!bill.ready(u32::MAX));
        assert_eq!(bill.remaining(u32::MAX, u32::MAX), u32::MAX - 1);
        // Tiny T with huge cost: charge stays within balance.
        let mut b2 = Billing::default();
        assert_eq!(b2.advance(u32::MAX, 54, 3), 3);
        assert_eq!(b2.paid(), 3);
        assert_eq!(b2.advance(u32::MAX, 54, 0), 0);
    }

    #[test]
    fn completed_job_does_not_charge_again() {
        let mut bill = Billing::default();
        let mut bal = 10_000u32;
        while !bill.ready(200) {
            let d = bill.advance(200, 108, bal);
            assert!(d <= bal);
            bal = bal.saturating_sub(d);
            assert!(bill.paid() <= 200);
        }
        assert_eq!(bill.paid(), 200);
        assert_eq!(bill.remaining(200, 108), 0);
        assert_eq!(bill.advance(200, 108, 10_000), 0);
        assert_eq!(bill.advance(200, 108, 10_000), 0);
        assert_eq!(bill.paid(), 200);
    }

    #[test]
    fn remaining_never_zero_until_ready() {
        let mut bill = Billing::default();
        assert_eq!(bill.remaining(800, 486), 486);
        bill.advance(800, 486, 1);
        let rem = bill.remaining(800, 486);
        assert!(rem >= 1);
        assert!(rem <= 486);
        assert!(!bill.ready(800));
        // Near completion still non-zero while unpaid.
        let mut near = Billing::default();
        let mut bal = 799u32;
        while near.paid() < 799 {
            let d = near.advance(800, 486, bal);
            if d == 0 {
                bal += 1;
                continue;
            }
            bal = bal.saturating_sub(d);
            if bal == 0 {
                bal = 50;
            }
        }
        assert!(!near.ready(800));
        assert!(near.remaining(800, 486) >= 1);
    }

    #[test]
    fn balance_clip_clears_remainder() {
        let mut bill = Billing::default();
        // Ideal first tick ~1.85; balance 1 clips and clears rem.
        assert_eq!(bill.advance(200, 108, 1), 1);
        // Next tick with funds starts fresh rate (no carried fraction): floor(200/108)=1.
        assert_eq!(bill.advance(200, 108, 100), 1);
        assert_eq!(bill.paid(), 2);
    }

    #[test]
    fn remaining_integer_paid_only_cost_800_t486() {
        // First tick pays 1 → remaining ceil(799*486/800)=486; second cumulative 3 → 485.
        let mut bill = Billing::default();
        assert_eq!(bill.remaining(800, 486), 486);

        assert_eq!(bill.advance(800, 486, 10_000), 1);
        assert_eq!(bill.paid(), 1);
        assert_eq!(bill.remaining(800, 486), 486);

        assert_eq!(bill.advance(800, 486, 10_000), 2);
        assert_eq!(bill.paid(), 3);
        assert_eq!(bill.remaining(800, 486), 485);
        assert!(!bill.ready(800));
    }

    #[test]
    fn pause_and_empty_balance_do_not_sneak_progress() {
        let mut bill = Billing::default();
        assert_eq!(bill.advance(800, 486, 10_000), 1);
        let paid = bill.paid();
        let rem = bill.remaining(800, 486);
        assert_eq!(paid, 1);
        assert_eq!(rem, 486);

        // Empty balance: no charge, paid and HUD remaining stay put (fraction kept).
        for _ in 0..5 {
            assert_eq!(bill.advance(800, 486, 0), 0);
            assert_eq!(bill.paid(), paid);
            assert_eq!(bill.remaining(800, 486), rem);
            assert!(!bill.ready(800));
        }

        // Resume continues from preserved fraction → +2 credits.
        assert_eq!(bill.advance(800, 486, 10_000), 2);
        assert_eq!(bill.paid(), 3);
        assert_eq!(bill.remaining(800, 486), 485);
    }

    #[test]
    fn remaining_large_mul_div_no_overflow() {
        let mut bill = Billing::default();
        // paid=1, unpaid near u32::MAX — u128 path must not saturate wrongly.
        assert_eq!(bill.advance(u32::MAX, 54, 1), 1);
        // Exact: ceil((MAX-1)*MAX / MAX) = MAX-1.
        assert_eq!(bill.remaining(u32::MAX, u32::MAX), u32::MAX - 1);
    }

    /// Acceptance: T486×2 + T378×39 + T486×8 with cost 800 → floor(800*(10/486+39/378))=99.
    #[test]
    fn rate_change_preserves_remainder_cost800_t486_t378() {
        let mut bill = Billing::default();
        let bal = 10_000u32;
        for _ in 0..2 {
            let _ = bill.advance(800, 486, bal);
        }
        for _ in 0..39 {
            let _ = bill.advance(800, 378, bal);
        }
        for _ in 0..8 {
            let _ = bill.advance(800, 486, bal);
        }
        assert_eq!(bill.paid(), 99);
        assert!(!bill.ready(800));
        // Cancel refunds paid only — must not be short by the truncated rescale bug.
        assert_eq!(bill.paid(), 99);
    }

    #[test]
    fn multiple_rate_changes_preserve_cumulative_floor() {
        let mut bill = Billing::default();
        let bal = 50_000u32;
        // Alternate several build periods; paid must match floor(Σ cost/T_i).
        let seq = [
            (486u32, 3u32),
            (378, 5),
            (594, 4),
            (378, 7),
            (486, 6),
            (810, 2),
            (486, 4),
        ];
        let mut num = 0u128;
        let mut den = 1u128;
        for &(t, n) in &seq {
            for _ in 0..n {
                let _ = bill.advance(800, t, bal);
                // exact Σ 800/t in reduced form via add
                let g = gcd_u128(den, u128::from(t));
                num = num * (u128::from(t) / g) + 800u128 * (den / g);
                den = den / g * u128::from(t);
                let gg = gcd_u128(num, den);
                num /= gg;
                den /= gg;
            }
        }
        let expected = (num / den) as u32;
        assert_eq!(bill.paid(), expected);
        assert!(bill.paid() < 800);
    }

    #[test]
    fn rate_change_then_empty_balance_keeps_fraction() {
        let mut bill = Billing::default();
        assert_eq!(bill.advance(800, 486, 10_000), 1);
        // Switch T while funded once more so rem is over a non-486 denom path.
        let d = bill.advance(800, 378, 10_000);
        assert!(d >= 1);
        let paid = bill.paid();
        let hud = bill.remaining(800, 378);
        for _ in 0..4 {
            assert_eq!(bill.advance(800, 378, 0), 0);
            assert_eq!(bill.paid(), paid);
            assert_eq!(bill.remaining(800, 378), hud);
        }
        // Thaw at the new T must continue (not restart from a truncated rem).
        let again = bill.advance(800, 378, 10_000);
        assert!(again >= 1);
        assert_eq!(bill.paid(), paid + again);
    }

    #[test]
    fn balance_clip_after_rate_change_clears_fraction() {
        let mut bill = Billing::default();
        assert_eq!(bill.advance(800, 486, 10_000), 1);
        // Rate change then clip: pay 1 below ideal, rem must clear.
        assert_eq!(bill.advance(800, 378, 1), 1);
        let paid = bill.paid();
        // Fresh rate with funds — no carried fraction from the clipped tick.
        let d = bill.advance(800, 378, 10_000);
        assert_eq!(d, 800 / 378); // floor(800/378)=2
        assert_eq!(bill.paid(), paid + d);
    }

    #[test]
    fn extreme_u32_rate_changes_no_panic_or_overcharge() {
        let mut bill = Billing::default();
        let cost = u32::MAX;
        // Mix huge coprime-ish periods; never pay more than balance or unpaid.
        let periods = [u32::MAX, u32::MAX - 1, 54, u32::MAX / 2, 3, u32::MAX - 3];
        let mut bal = 100u32;
        for &t in &periods {
            let d = bill.advance(cost, t, bal);
            assert!(d <= bal);
            assert!(bill.paid() <= cost);
            bal = bal.saturating_sub(d);
            if bal == 0 {
                bal = 7;
            }
        }
        assert!(!bill.ready(cost) || bill.paid() == cost);
        // Empty freeze still safe at extreme T.
        assert_eq!(bill.advance(cost, u32::MAX, 0), 0);
    }

    #[test]
    fn many_distinct_denominators_stay_exact_until_cap() {
        let mut bill = Billing::default();
        let bal = 100_000u32;
        // Many distinct 54-multiples (material T values); cumulative floor must match.
        // T972: 800/972 < 1, so a tick may charge 0 when the cumulative floor does not rise.
        let periods: [u32; 12] = [486, 378, 594, 810, 972, 108, 216, 324, 540, 702, 864, 162];
        let mut num = 0u128;
        let mut den = 1u128;
        let mut saw_zero_charge = false;
        for (i, &t) in periods.iter().enumerate() {
            let n = (i as u32 % 3) + 1;
            for _ in 0..n {
                let before = (num / den).min(800) as u32;
                let d = bill.advance(800, t, bal);
                let g = gcd_u128(den, u128::from(t));
                num = num * (u128::from(t) / g) + 800u128 * (den / g);
                den = den / g * u128::from(t);
                let gg = gcd_u128(num, den);
                num /= gg;
                den /= gg;
                let after = (num / den).min(800) as u32;
                assert_eq!(d, after - before);
                assert_eq!(bill.paid(), after);
                if d == 0 {
                    saw_zero_charge = true;
                }
            }
        }
        let expected = (num / den) as u32;
        assert_eq!(bill.paid(), expected.min(800));
        assert!(saw_zero_charge);
    }

    #[test]
    fn gcd_helpers_and_frac_cap_constants() {
        assert_eq!(gcd_u128(486, 378), 54);
        assert_eq!(FRAC_DENOM_CAP, u32::MAX);
        let (num, den) = add_rate_fraction(800, 378, 142, 486);
        // 142/486 + 800/378 must be exact in u128.
        let cross = 142u128 * 378u128 + 800u128 * 486u128;
        assert_eq!(num * 486u128 * 378u128, cross * den);
        let g = gcd_u128(486, 378);
        assert_eq!(den, (486 / g) * 378);
    }

    #[test]
    fn same_t_keeps_denom_stable_without_reduce() {
        // Constant T must keep denom == T so the next tick stays on the rem/T fast path.
        let mut bill = Billing::default();
        let bal = 10_000u32;
        let t = 486u32;
        assert_eq!(bill.advance(800, t, bal), 1);
        assert_eq!(bill.denom, t);
        assert_eq!(bill.rem, 314); // 800 % 486, not GCD-reduced to 157/243
        for _ in 0..20 {
            let _ = bill.advance(800, t, bal);
            assert!(bill.ready(800) || bill.denom == t);
        }
        assert!(bill.paid() >= 1);
    }

    #[test]
    fn rate_change_to_99_then_extreme_denom_safe() {
        // Same acceptance sequence as rate_change_preserves_remainder: paid == 99.
        let mut bill = Billing::default();
        let bal = 10_000u32;
        for _ in 0..2 {
            let _ = bill.advance(800, 486, bal);
        }
        for _ in 0..39 {
            let _ = bill.advance(800, 378, bal);
        }
        for _ in 0..8 {
            let _ = bill.advance(800, 486, bal);
        }
        assert_eq!(bill.paid(), 99);

        // Extreme coprime-ish T history must not panic or overcharge.
        let mut extreme = Billing::default();
        let cost = u32::MAX;
        let mut ebal = 50u32;
        for &t in &[u32::MAX, u32::MAX - 1, 3u32, u32::MAX / 2, 54u32] {
            let d = extreme.advance(cost, t, ebal);
            assert!(d <= ebal);
            assert!(extreme.paid() <= cost);
            ebal = ebal.saturating_sub(d).max(1);
        }
    }
}
