//! Optional battlefield measurements for scripted runs. A prepared view may
//! be invalidated before display, so paints and submissions have separate counts.

use web_time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Profile {
    pub poses: Duration,
    pub ground: Duration,
    pub fog: Duration,
    pub scenery: Duration,
    pub bodies: Duration,
    pub scale: Duration,
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub submit: Duration,
    pub paints: u64,
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub presented: u64,
    pub sampled: u64,
    pub candidates: u64,
    pub drawn: u64,
}

impl Profile {
    pub fn timed(slot: Option<&mut Duration>, draw: impl FnOnce()) {
        let start = slot.as_ref().map(|_| Instant::now());
        draw();
        if let (Some(slot), Some(start)) = (slot, start) {
            *slot += start.elapsed();
        }
    }

    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub fn report(&self, offscreen: bool) {
        if self.paints == 0 {
            return;
        }
        let per_paint = |v: Duration| v.as_secs_f64() * 1e6 / self.paints as f64;
        let per_submission = |v: Duration| v.as_secs_f64() * 1e6 / self.presented.max(1) as f64;
        let submission = if offscreen { "overlay" } else { "submit" };
        println!(
            "world_profile paints={} presented={} sampled={} candidates={} drawn={} \
             mean_pose_us={:.2} mean_ground_us={:.2} mean_fog_us={:.2} mean_scenery_us={:.2} \
             mean_bodies_us={:.2} mean_scale_us={:.2} mean_{submission}_us={:.2}",
            self.paints,
            self.presented,
            self.sampled,
            self.candidates,
            self.drawn,
            per_paint(self.poses),
            per_paint(self.ground),
            per_paint(self.fog),
            per_paint(self.scenery),
            per_paint(self.bodies),
            per_submission(self.scale),
            per_submission(self.submit),
        );
    }
}
