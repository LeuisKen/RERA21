//! Display state which cannot be inferred from the current simulation alone.
//! Asset sheets, catalog indices, live pointer gestures and clocks stay local.
use super::indicators::SavedIndicators;
use super::radar_events::ActiveRadarEvent;
use super::tabs::Tabs;
use super::{CameoStripOrder, Hud, TAB_VEHICLE};
use std::collections::HashMap;
use web_time::Instant;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SavedSidebar {
    tab: u8,
    offset: usize,
    tabs: Tabs,
    strips: CameoStripOrder,
    indicators: SavedIndicators,
    icon_flashes: HashMap<String, u32>,
    last_cue: u32,
    alerts: Vec<ActiveRadarEvent>,
}

impl SavedSidebar {
    pub(crate) fn valid(&self) -> bool {
        self.tab <= TAB_VEHICLE
            && self.offset <= u32::MAX as usize
            && self.indicators.valid()
            && self.alerts.iter().all(ActiveRadarEvent::valid)
    }
}

impl Hud {
    pub(crate) fn saved_sidebar(&self) -> SavedSidebar {
        SavedSidebar {
            tab: self.active_tab,
            offset: self.page_offset,
            tabs: self.tabs.clone(),
            strips: self.cameo_strips.clone(),
            indicators: SavedIndicators::capture(
                &self.power_meter,
                &self.radar_cover,
                self.ui_now(),
            ),
            icon_flashes: self.icon_flashes.clone(),
            last_cue: self.last_cue_seq,
            alerts: self.radar_events.active().to_vec(),
        }
    }

    pub(crate) fn restore_sidebar(&mut self, saved: SavedSidebar, now: Instant) {
        self.active_tab = saved.tab;
        self.page_offset = saved.offset;
        self.row_inset = Default::default();
        self.tabs = saved.tabs;
        self.cameo_strips = saved.strips;
        (self.power_meter, self.radar_cover) = saved.indicators.restore(now);
        self.icon_flashes = saved.icon_flashes;
        self.last_cue_seq = saved.last_cue;
        self.radar_events.restore_events(saved.alerts);
    }
}
