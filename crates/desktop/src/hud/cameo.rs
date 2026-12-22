//! Production cameo list: retained strip order, queue overlays, clock, hover titles.

use std::cmp::Ordering;
use std::collections::HashMap;

use rera21_assets::ini::Ini;
use rera21_match::battle::support::SupportView;
use rera21_match::battle::{Card, Current, QueueView};

pub(super) const TAB_STRUCTURES: u8 = 0;
pub(super) const TAB_DEFENSE: u8 = 1;
pub(super) const TAB_INFANTRY: u8 = 2;
pub(super) const TAB_VEHICLE: u8 = 3;
pub(super) const TAB_AIRCRAFT: u8 = 4;

pub(super) const TICKS_PER_SECOND: u32 = 15;

/// Match / Card kind for vehicles (aircraft + naval flags only apply here).
const KIND_VEHICLE: u8 = 1;

/// Art sections packs actually ship Cameo under (catalog ids may be absent).
const CAMEO_ALIASES: &[(&str, &str)] = &[
    ("NABRCK", "NAHAND"),
    ("GARADR", "GAAIRC"),
    ("YARADR", "NAPSIS"),
];

/// Cached rules fields for one type id (filled once; own-side uses live player side).
/// `name` is the localized label (plaintext Name/UIName or CSF); empty when unresolved
/// so equal keys use insert-tie order instead of type-id letter order.
#[derive(Debug, Clone)]
pub(super) struct CameoRulesMeta {
    pub planning_side: Option<i32>,
    pub considered_aircraft: bool,
    pub naval: bool,
    pub tech_level: i32,
    pub name: String,
    pub registry_index: usize,
}

/// Comparator inputs projected from cached rules + live catalog cost / tab.
#[derive(Debug, Clone)]
pub(super) struct CameoSortKey {
    pub own_side: bool,
    pub aircraft: bool,
    pub naval: bool,
    pub tech_level: i32,
    pub cost: i32,
    pub name: String,
    pub registry_index: usize,
}

/// Four-button sidebar groups air with ground without merging production queues.
pub(super) fn sidebar_tab(tab: u8) -> u8 {
    if tab == TAB_AIRCRAFT {
        TAB_VEHICLE
    } else {
        tab
    }
}

/// Retained strip identities for sidebar tabs 0..3 (vehicle strip also holds air).
/// Survivors keep relative order; new ids insert via [`CameoSortKey::inserts_before`].
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct CameoStripOrder {
    strips: [Vec<String>; 4],
    #[serde(skip)]
    positions: [Vec<usize>; 4],
}

impl CameoStripOrder {
    #[cfg(test)]
    pub(super) fn strip(&self, tab: u8) -> &[String] {
        &self.strips[usize::from(sidebar_tab(tab))]
    }
}

fn card_visible(card: &Card, tab: u8, queues: &[QueueView], current: Option<&Current>) -> bool {
    sidebar_tab(card.tab) == tab
        && (card.unlocked
            || if queues.is_empty() {
                current.is_some_and(|head| same_type_id(&head.type_id, &card.type_id))
            } else {
                type_in_tab_queues(queues, tab, &card.type_id)
            })
}

#[cfg(test)]
/// One-shot strip from an empty owner (tests / callers without retained state).
pub(super) fn collect_catalog_items<'a>(
    catalog: &'a [Card],
    tab: u8,
    queues: &[QueueView],
    current: Option<&Current>,
    key_of: impl FnMut(&Card) -> CameoSortKey,
) -> Vec<&'a Card> {
    let mut strips = CameoStripOrder::default();
    reconcile_catalog_items(&mut strips, catalog, tab, queues, current, key_of)
}

/// Native strip reconcile: keep survivors, insert newcomers, prune missing.
/// Stable membership skips sort keys and name allocation entirely.
pub(super) fn reconcile_catalog_items<'a>(
    strips: &mut CameoStripOrder,
    catalog: &'a [Card],
    tab: u8,
    queues: &[QueueView],
    current: Option<&Current>,
    mut key_of: impl FnMut(&Card) -> CameoSortKey,
) -> Vec<&'a Card> {
    let tab = sidebar_tab(tab);
    let index = usize::from(tab);
    let Some(strip) = strips.strips.get_mut(index) else {
        return Vec::new();
    };
    let positions = &mut strips.positions[index];
    let shown = |card: &Card| card_visible(card, tab, queues, current);

    // A catalog snapshot can be replaced or reordered even when its length stays
    // constant. Validate the cached positions against live identities in linear time.
    if positions.len() == strip.len()
        && positions.iter().zip(strip.iter()).all(|(&pos, id)| {
            catalog
                .get(pos)
                .is_some_and(|c| same_type_id(id, &c.type_id) && shown(c))
        })
        && catalog.iter().filter(|c| shown(c)).count() == strip.len()
    {
        return positions.iter().map(|&pos| &catalog[pos]).collect();
    }

    // Only membership changes need comparison keys. Resolve ties in admission
    // order from the rules list, independently of the catalog's lookup order.
    let mut visible: Vec<_> = catalog
        .iter()
        .enumerate()
        .filter(|(_, card)| shown(card))
        .map(|(pos, card)| (pos, normalize_type_id(&card.type_id), key_of(card)))
        .collect();
    visible.sort_by_key(|(_, _, key)| key.registry_index);
    strip.retain(|id| visible.iter().any(|(_, live, _)| live == id));
    positions.clear();
    positions.extend(
        strip
            .iter()
            .filter_map(|id| visible.iter().position(|(_, live, _)| id == live)),
    );
    for (i, (_, id, key)) in visible.iter().enumerate() {
        if id.is_empty() || strip.contains(id) {
            continue;
        }
        let at = positions
            .iter()
            .position(|&j| {
                let prior = &visible[j].2;
                // With no registry the catalog itself is the only ordering evidence.
                key.inserts_before(prior)
                    && (key.registry_index != usize::MAX
                        || prior.registry_index != usize::MAX
                        || !prior.inserts_before(key))
            })
            .unwrap_or(strip.len());
        strip.insert(at, id.clone());
        positions.insert(at, i);
    }
    for pos in positions.iter_mut() {
        *pos = visible[*pos].0;
    }
    positions.iter().map(|&pos| &catalog[pos]).collect()
}

/// Fill missing type entries from rules once; later draws only hit the map.
pub(super) fn ensure_cameo_rules_meta(
    cache: &mut HashMap<String, CameoRulesMeta>,
    rules: &Ini,
    csf: &HashMap<String, String>,
    catalog: &[Card],
) {
    for card in catalog {
        if cache.contains_key(card.type_id.trim()) {
            continue;
        }
        let key = normalize_type_id(&card.type_id);
        if key.is_empty() || cache.contains_key(&key) {
            continue;
        }
        let meta = resolve_cameo_rules_meta(rules, csf, &key);
        cache.insert(key, meta);
    }
}

pub(super) fn resolve_cameo_rules_meta(
    rules: &Ini,
    csf: &HashMap<String, String>,
    type_id: &str,
) -> CameoRulesMeta {
    let id = normalize_type_id(type_id);
    let planning_side = rules
        .get(&id, "AIBasePlanningSide")
        .and_then(|v| parse_ini_i32(v));
    let considered_aircraft = match rules.get(&id, "ConsideredAircraft") {
        Some(v) => ini_flag_yes(Some(v)),
        None => rules
            .section("AircraftTypes")
            .map(|rows| rows.iter().any(|(_, value)| same_type_id(value, &id)))
            .unwrap_or(false),
    };
    let naval = ini_flag_yes(rules.get(&id, "Naval"));
    let tech_level = rules
        .get(&id, "TechLevel")
        .and_then(parse_ini_i32)
        .unwrap_or(0);
    let registry_index = [
        "BuildingTypes",
        "InfantryTypes",
        "VehicleTypes",
        "AircraftTypes",
    ]
    .into_iter()
    .filter_map(|name| rules.section(name))
    .find_map(|rows| rows.iter().position(|(_, value)| same_type_id(value, &id)))
    .unwrap_or(usize::MAX);
    let name = techno_display_name(Some(rules), Some(csf), &id);
    CameoRulesMeta {
        registry_index,
        planning_side,
        considered_aircraft,
        naval,
        tech_level,
        name,
    }
}

pub(super) fn sort_key_for_card(
    card: &Card,
    meta: &CameoRulesMeta,
    player_side: u8,
) -> CameoSortKey {
    let vehicle = card.kind == KIND_VEHICLE;
    let aircraft = vehicle && meta.considered_aircraft;
    let naval = vehicle && meta.naval;
    let own_side = match meta.planning_side {
        Some(side) => planning_side_matches(side, player_side),
        // Missing planning side: keep catalog members together as own-faction.
        None => true,
    };
    let cost = i32::try_from(card.cost).unwrap_or(i32::MAX);
    CameoSortKey {
        own_side,
        aircraft,
        naval,
        tech_level: meta.tech_level,
        cost,
        name: meta.name.clone(),
        registry_index: meta.registry_index,
    }
}

/// Fallback when rules cache is absent (tests / missing assets).
/// For unregistered exact ties, retain catalog order.
pub(super) fn fallback_sort_key(card: &Card) -> CameoSortKey {
    let vehicle = card.kind == KIND_VEHICLE;
    CameoSortKey {
        own_side: true,
        aircraft: vehicle && card.tab == TAB_AIRCRAFT,
        naval: false,
        tech_level: 0,
        cost: i32::try_from(card.cost).unwrap_or(i32::MAX),
        name: String::new(),
        registry_index: usize::MAX,
    }
}

fn planning_side_matches(planning: i32, player_side: u8) -> bool {
    match player_side {
        0 => planning == 0,
        1 => planning == 1,
        // Third house accepts 2 and legacy 4.
        2 => planning == 2 || planning == 4,
        _ => false,
    }
}

impl CameoSortKey {
    /// Native insertion predicate: equal names also return true (new precedes old).
    pub(super) fn inserts_before(&self, other: &Self) -> bool {
        if self.own_side != other.own_side {
            return self.own_side;
        }
        let a_ground = !self.aircraft && !self.naval;
        let b_ground = !other.aircraft && !other.naval;
        if a_ground {
            if other.aircraft {
                return true;
            }
        } else if self.aircraft {
            if b_ground {
                return false;
            }
        } else if self.naval && (b_ground || other.aircraft) {
            return false;
        }
        if (a_ground || self.aircraft) && other.naval {
            return true;
        }
        if self.tech_level != other.tech_level {
            return self.tech_level < other.tech_level;
        }
        if self.cost != other.cost {
            return self.cost < other.cost;
        }
        // UTF-16 code units through first NUL — not Unicode scalar order.
        self.name
            .encode_utf16()
            .take_while(|unit| *unit != 0)
            .cmp(other.name.encode_utf16().take_while(|unit| *unit != 0))
            != Ordering::Greater
    }
}

fn parse_ini_i32(raw: &str) -> Option<i32> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i32>().ok()
}

fn ini_flag_yes(raw: Option<&str>) -> bool {
    let Some(v) = raw.map(str::trim) else {
        return false;
    };
    v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true") || v == "1"
}

/// Match a cameo to its production queue among same-panel records (head first, else items).
pub(super) fn queue_for_type<'a>(
    queues: &'a [QueueView],
    tab: u8,
    type_id: &str,
) -> Option<&'a QueueView> {
    let mut item_hit = None;
    for q in queues {
        if sidebar_tab(q.tab) != sidebar_tab(tab) {
            continue;
        }
        if same_type_id(&q.head.type_id, type_id) {
            return Some(q);
        }
        if item_hit.is_none() && q.items.iter().any(|id| same_type_id(id, type_id)) {
            item_hit = Some(q);
        }
    }
    item_hit
}

pub(super) fn type_in_tab_queues(queues: &[QueueView], tab: u8, type_id: &str) -> bool {
    queue_for_type(queues, tab, type_id).is_some()
}

pub(super) fn count_queued_type(items: &[String], type_id: &str) -> usize {
    items.iter().filter(|id| same_type_id(id, type_id)).count()
}

/// Overlay state for one cameo against live queues / legacy current.
pub(super) struct CameoQueueOverlay<'a> {
    pub is_head: bool,
    pub paused: bool,
    /// Only the type currently being produced owns a clock and pause state.
    pub head: Option<&'a Current>,
    pub queued_count: usize,
}

pub(super) fn cameo_queue_overlay<'a>(
    queues: &'a [QueueView],
    current: Option<&'a Current>,
    tab: u8,
    type_id: &str,
) -> CameoQueueOverlay<'a> {
    let queues_nonempty = !queues.is_empty();
    if queues_nonempty {
        if let Some(q) = queue_for_type(queues, tab, type_id) {
            let is_head = same_type_id(&q.head.type_id, type_id);
            let queued_count = count_queued_type(&q.items, type_id);
            return CameoQueueOverlay {
                is_head,
                paused: is_head && q.paused && !q.head.ready,
                head: is_head.then_some(&q.head),
                queued_count,
            };
        }
        return CameoQueueOverlay {
            is_head: false,
            paused: false,
            head: None,
            queued_count: 0,
        };
    }
    // Legacy single `current` when queues absent/empty.
    let head = current.filter(|h| same_type_id(&h.type_id, type_id));
    CameoQueueOverlay {
        is_head: head.is_some(),
        paused: false,
        head,
        queued_count: 0,
    }
}

/// Stage zero uses frame one. Frame zero is blank. Completed jobs skip
/// this draw in the caller, short sheets clamp to their final frame.
pub(super) fn cameo_clock_frame(remaining: u32, total: u32, frame_count: usize) -> usize {
    if total == 0 || frame_count <= 1 {
        return 0;
    }
    let done = u64::from(total.saturating_sub(remaining));
    let span = (frame_count - 1) as u64;
    let stage = done.saturating_mul(span) / u64::from(total);
    (stage + 1).min(span) as usize
}

/// Head (started / hold / ready) hides a lone "1"; other queued rows still show quantity 1.
pub(super) fn show_cameo_quantity(queued_count: usize, is_head: bool) -> bool {
    if queued_count == 0 {
        return false;
    }
    if is_head {
        queued_count > 1
    } else {
        true
    }
}

/// Hover / tip text uses the display label — never a bare internal id when a name exists.
/// Name and price stay on separate lines; `ready_label` is TXT_READY (or fallback).
/// `unlocked` is tech/producer gate; busy / unfunded (`enabled=false`) must not read as locked.
pub(super) fn build_cameo_title(
    label: &str,
    cost: u32,
    unlocked: bool,
    ready: bool,
    ready_label: &str,
) -> String {
    let label = label.trim();
    let label = if label.is_empty() { "???" } else { label };
    let ready_word = {
        let t = ready_label.trim();
        if t.is_empty() {
            "READY"
        } else {
            t
        }
    };
    if ready {
        if cost > 0 {
            format!("{label} {ready_word}\n${cost}")
        } else {
            format!("{label} {ready_word}")
        }
    } else if !unlocked {
        format!("{label} 未解锁")
    } else if cost > 0 {
        format!("{label}\n${cost}")
    } else {
        label.to_string()
    }
}

/// Separate status and count plates, including two pixels of padding per side.
pub(super) fn status_label_offset(
    cw: i32,
    ch: i32,
    label_w: i32,
    size: i32,
    count_x: Option<i32>,
) -> (i32, i32) {
    let center = (cw / 2 - label_w / 2).max(0);
    let row = size + 2;
    match count_x {
        None => (center, 1),
        Some(x) if label_w + 6 > x && ch >= 2 * row => (center, 1 + row),
        Some(_) => (2, 1),
    }
}

/// The number's advance ends at the right edge, with the plate clipped to the slot.
pub(super) fn quantity_label_offset(cw: i32, label_w: i32) -> (i32, i32) {
    ((cw - label_w).max(0), 1)
}

/// CSF status word with English fallback when the language table omits the key.
pub(super) fn cameo_status_word(
    csf: Option<&HashMap<String, String>>,
    key: &str,
    fallback: &str,
) -> String {
    csf.and_then(|table| lookup_csf(table, key))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Tip plate right edge: hug the card with a small gap, but never enter the sidebar.
pub(super) fn hover_tip_right(hit_x: i32, battle_w: i32) -> i32 {
    const GAP: i32 = 6;
    const MARGIN: i32 = 8;
    (hit_x - GAP).min(battle_w).max(MARGIN)
}

/// Max text width available left of a cameo (battle strip only; excludes plate pad).
pub(super) fn hover_tip_text_max_w(hit_x: i32, battle_w: i32) -> i32 {
    const MARGIN: i32 = 8;
    const PAD_X: i32 = 6;
    const MAX_TIP_W: i32 = 280;
    let right = hover_tip_right(hit_x, battle_w);
    let plate_max = (right - MARGIN).clamp(40, MAX_TIP_W);
    (plate_max - PAD_X * 2).max(1)
}

/// Tip plate immediately left of a hit from measured content size.
///
/// Short tips hug the card when it sits in the battle strip; sidebar cameos pin the
/// plate to the sidebar's outer edge so icons stay uncovered. Never overlaps the card.
/// Returns plate `(x, y, w, h)` including readable padding around the text.
pub(super) fn hover_tip_box(
    hit_x: i32,
    hit_y: i32,
    _hit_w: i32,
    _hit_h: i32,
    content_w: i32,
    content_h: i32,
    battle_w: i32,
    canvas_h: i32,
) -> (i32, i32, i32, i32) {
    const MARGIN: i32 = 8;
    const PAD_X: i32 = 6;
    const PAD_Y: i32 = 4;
    const MAX_TIP_W: i32 = 280;
    const MAX_TIP_H: i32 = 72;
    let right = hover_tip_right(hit_x, battle_w);
    let want_w = (content_w.saturating_add(PAD_X * 2))
        .clamp(1, MAX_TIP_W)
        .min((right - MARGIN).max(1));
    let x = (right - want_w).max(MARGIN);
    let w = (right - x).min(want_w).max(1);
    let want_h = (content_h.saturating_add(PAD_Y * 2)).clamp(1, MAX_TIP_H);
    let max_h = want_h.min(canvas_h.saturating_sub(MARGIN * 2).max(1));
    let y = hit_y.clamp(MARGIN, canvas_h.saturating_sub(max_h + MARGIN));
    let h = max_h.min(canvas_h.saturating_sub(y + MARGIN).max(1));
    (x, y, w, h)
}

/// Dual-column page cap: ceil-align so the last (odd) card stays reachable.
pub(super) fn cameo_page_max_offset(total: usize, slots: usize, columns: usize) -> usize {
    if total <= slots || slots == 0 || columns == 0 {
        return 0;
    }
    let min_needed = total - slots;
    let step = columns;
    ((min_needed + step - 1) / step).saturating_mul(step)
}

/// Clamp a column-stepped page offset into the reachable window.
pub(super) fn clamp_cameo_page_offset(
    offset: usize,
    total: usize,
    slots: usize,
    columns: usize,
) -> usize {
    if columns == 0 {
        return 0;
    }
    let aligned = offset - (offset % columns);
    aligned.min(cameo_page_max_offset(total, slots, columns))
}

/// Hover title for support — never includes build cost; timer uses ceil(ticks/15).
/// READY / HOLD words come from the language table (caller resolves TXT_* fallbacks).
pub(super) fn support_cameo_title(
    rules: Option<&Ini>,
    csf: Option<&HashMap<String, String>>,
    item: &SupportView,
    ready_label: &str,
    hold_label: &str,
) -> String {
    let resolved = techno_display_name(rules, csf, &item.key);
    let label = if resolved.is_empty() {
        item.key.as_str()
    } else {
        resolved.as_str()
    };
    let ready_word = {
        let t = ready_label.trim();
        if t.is_empty() {
            "READY"
        } else {
            t
        }
    };
    let hold_word = {
        let t = hold_label.trim();
        if t.is_empty() {
            "HOLD"
        } else {
            t
        }
    };
    if item.ready {
        format!("{label}\n{ready_word}")
    } else if item.paused {
        format!("{label}\n{hold_word} {}", format_support_timer(item.remaining))
    } else {
        format!("{label}\n{}", format_support_timer(item.remaining))
    }
}

/// Localized techno label for sort + hover.
/// Prefer `UIName` (plaintext, then mounted CSF); fall back to `Name` / `Name:{id}`.
/// Returns empty when nothing resolves — callers keep type id for tips, empty for sort.
pub(super) fn techno_display_name(
    rules: Option<&Ini>,
    csf: Option<&HashMap<String, String>>,
    key: &str,
) -> String {
    let id = key.trim();
    if id.is_empty() {
        return String::new();
    }
    let Some(rules) = rules else {
        return String::new();
    };
    if let Some(ui) = plaintext_ini_label(rules, id, "UIName") {
        return ui;
    }
    if let Some(hit) = resolve_ini_csf_label(rules, csf, id, "UIName") {
        return hit;
    }
    if let Some(name) = plaintext_ini_label(rules, id, "Name") {
        return name;
    }
    if let Some(hit) = resolve_ini_csf_label(rules, csf, id, "Name") {
        return hit;
    }
    if let Some(csf) = csf {
        if let Some(hit) = lookup_csf(csf, &format!("Name:{id}")) {
            return hit;
        }
    }
    String::new()
}

pub(super) fn support_display_name(
    rules: Option<&Ini>,
    csf: Option<&HashMap<String, String>>,
    key: &str,
) -> String {
    let resolved = techno_display_name(rules, csf, key);
    if resolved.is_empty() {
        key.trim().to_string()
    } else {
        resolved
    }
}

fn plaintext_ini_label(rules: &Ini, section: &str, key: &str) -> Option<String> {
    let raw = rules.get(section, key)?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") || raw.contains(':') {
        return None;
    }
    Some(raw.to_string())
}

fn resolve_ini_csf_label(
    rules: &Ini,
    csf: Option<&HashMap<String, String>>,
    section: &str,
    field: &str,
) -> Option<String> {
    let raw = rules.get(section, field)?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
        return None;
    }
    let csf = csf?;
    lookup_csf(csf, raw).or_else(|| {
        let stripped = raw.trim_start_matches('$');
        if stripped != raw {
            lookup_csf(csf, stripped)
        } else if !stripped.to_ascii_lowercase().starts_with("name:") {
            lookup_csf(csf, &format!("Name:{stripped}"))
        } else {
            None
        }
    })
}

pub(super) fn lookup_csf(csf: &HashMap<String, String>, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    csf.get(&key.to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .cloned()
}

pub(super) fn format_support_timer(remaining_ticks: u32) -> String {
    let seconds = remaining_ticks.saturating_add(TICKS_PER_SECOND - 1) / TICKS_PER_SECOND;
    let m = seconds / 60;
    let s = seconds % 60;
    format!("{m}:{s:02}")
}

pub(super) fn normalize_type_id(type_id: &str) -> String {
    type_id.trim().to_ascii_uppercase()
}

pub(super) fn same_type_id(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

pub(super) fn resolve_cameo_shp_name(
    art_ini: &Ini,
    rules_ini: &Ini,
    type_id: &str,
) -> Option<String> {
    let id = normalize_type_id(type_id);
    if id.is_empty() {
        return None;
    }
    let alias = CAMEO_ALIASES
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, v)| (*v).to_string());
    let mut image = alias.clone().unwrap_or_else(|| id.clone());
    if let Some(redirected) = rules_ini.get(&id, "Image") {
        let redirected = redirected.trim();
        if !redirected.is_empty()
            && !redirected.eq_ignore_ascii_case("none")
            && !redirected.eq_ignore_ascii_case("null")
        {
            image = redirected.to_string();
        } else if let Some(alias) = &alias {
            if let Some(alias_image) = rules_ini.get(alias, "Image") {
                let alias_image = alias_image.trim();
                if !alias_image.is_empty()
                    && !alias_image.eq_ignore_ascii_case("none")
                    && !alias_image.eq_ignore_ascii_case("null")
                {
                    image = alias_image.to_string();
                } else {
                    image = alias.clone();
                }
            } else {
                image = alias.clone();
            }
        }
    }

    let cameo = art_ini
        .get(&image, "Cameo")
        .or_else(|| alias.as_ref().and_then(|a| art_ini.get(a, "Cameo")))
        .or_else(|| art_ini.get(&id, "Cameo"))
        .unwrap_or("")
        .trim();
    if cameo.is_empty() || cameo.eq_ignore_ascii_case("none") || cameo.eq_ignore_ascii_case("null")
    {
        return None;
    }
    let base = cameo.trim_end_matches(".shp").trim_end_matches(".SHP");
    if base.is_empty() {
        return None;
    }
    Some(format!("{}.shp", base.to_ascii_lowercase()))
}

pub(super) fn guess_cameo_shp(type_or_icon: &str) -> Option<String> {
    let lower = type_or_icon.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.ends_with(".shp") {
        return Some(lower);
    }
    if lower.ends_with("icon") {
        return Some(format!("{lower}.shp"));
    }
    Some(format!("{lower}icon.shp"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_match::battle::Current;

    fn card(type_id: &str, tab: u8, unlocked: bool) -> Card {
        Card {
            type_id: type_id.into(),
            kind: 1,
            tab,
            cost: 100,
            ticks: 10,
            w: 1,
            h: 1,
            unlocked,
            enabled: unlocked,
            water_bound: false,
            adjacent: 1,
        }
    }

    fn head(type_id: &str, remaining: u32, total: u32, ready: bool) -> Current {
        Current {
            type_id: type_id.into(),
            remaining,
            total,
            ready,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        }
    }

    #[test]
    fn explicit_aircraft_flag_beats_production_lane() {
        let rules = Ini::parse(b"[AircraftTypes]\n0=JET\n1=AIR\n[JET]\nConsideredAircraft=no\n[VehicleTypes]\n0=HOVER\n[HOVER]\nConsideredAircraft=yes\n").unwrap();
        let csf = HashMap::new();
        for (name, tab, expected) in [
            ("JET", TAB_AIRCRAFT, false),
            ("AIR", TAB_AIRCRAFT, true),
            ("HOVER", TAB_VEHICLE, true),
        ] {
            let meta = resolve_cameo_rules_meta(&rules, &csf, name);
            let mut item = card(name, tab, true);
            item.kind = KIND_VEHICLE;
            assert_eq!(sort_key_for_card(&item, &meta, 0).aircraft, expected);
        }
    }

    #[test]
    fn exact_production_stage_opens_the_next_clock_frame() {
        for (left, expected) in [(486, 1), (478, 1), (477, 2), (243, 28), (9, 54)] {
            assert_eq!(cameo_clock_frame(left, 486, 55), expected);
        }
    }

    #[test]
    fn catalog_sort_puts_land_before_aircraft_on_vehicle_panel() {
        // Catalog lists air first; vehicle panel must still show land before air.
        let catalog = vec![
            card("ORCA", TAB_AIRCRAFT, true),
            card("DEST", TAB_VEHICLE, true),
            card("MTNK", TAB_VEHICLE, true),
            card("HTNK", TAB_VEHICLE, false), // locked idle → hidden
        ];
        let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, fallback_sort_key);
        let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
        assert_eq!(ids, ["DEST", "MTNK", "ORCA"]);
    }

    #[test]
    fn fallback_keeps_catalog_index_not_type_id_letters() {
        // Without rules/CSF, equal keys must not reorder by "DEST" < "MTNK".
        let catalog = vec![
            card("MTNK", TAB_VEHICLE, true),
            card("DEST", TAB_VEHICLE, true),
            card("APOC", TAB_VEHICLE, false),
        ];
        let queues = [QueueView {
            tab: TAB_VEHICLE,
            head: head("DEST", 4, 10, false),
            paused: true,
            items: vec!["DEST".into()],
        }];
        let items = collect_catalog_items(&catalog, TAB_VEHICLE, &queues, None, fallback_sort_key);
        let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
        assert_eq!(ids, ["MTNK", "DEST"]);
    }

    #[test]
    fn catalog_sort_uses_side_mobility_tech_cost_and_name() {
        // Air listed first; naval / foreign / higher tech must not win by catalog index.
        let mut allied_tank = card("MTNK", TAB_VEHICLE, true);
        allied_tank.cost = 700;
        let mut destroyer = card("DEST", TAB_VEHICLE, true);
        destroyer.cost = 1000;
        let mut orca = card("ORCA", TAB_AIRCRAFT, true);
        orca.cost = 1000;
        let mut soviet = card("HTNK", TAB_VEHICLE, true);
        soviet.cost = 800;
        let catalog = vec![
            orca.clone(),
            destroyer.clone(),
            soviet.clone(),
            allied_tank.clone(),
        ];

        let rules = Ini::parse(
            b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nName=Grizzly Tank\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nName=Destroyer\n\
              [ORCA]\nAIBasePlanningSide=0\nTechLevel=3\nName=Harrier\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nName=Rhino Tank\n",
        )
        .unwrap();
        let csf = HashMap::new();
        let mut cache = HashMap::new();
        ensure_cameo_rules_meta(&mut cache, &rules, &csf, &catalog);
        let player_side = 0u8;
        let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, |c| {
            let meta = cache
                .get(&normalize_type_id(&c.type_id))
                .cloned()
                .unwrap_or_else(|| resolve_cameo_rules_meta(&rules, &csf, &c.type_id));
            sort_key_for_card(c, &meta, player_side)
        });
        let ids: Vec<&str> = items.iter().map(|c| c.type_id.as_str()).collect();
        // Own side first: MTNK (ground) → ORCA (air) → DEST (naval); HTNK foreign last.
        assert_eq!(ids, ["MTNK", "ORCA", "DEST", "HTNK"]);

        // Same side/mobility: lower TechLevel, then cost, then UTF-16 name.
        let mut cheap = card("FV", TAB_VEHICLE, true);
        cheap.cost = 600;
        let mut pricey = card("SREF", TAB_VEHICLE, true);
        pricey.cost = 1200;
        let catalog2 = vec![pricey.clone(), cheap.clone()];
        let rules2 = Ini::parse(
            b"[FV]\nAIBasePlanningSide=0\nTechLevel=2\nName=IFV\n\
              [SREF]\nAIBasePlanningSide=0\nTechLevel=2\nName=Prism Tank\n",
        )
        .unwrap();
        let mut cache2 = HashMap::new();
        ensure_cameo_rules_meta(&mut cache2, &rules2, &csf, &catalog2);
        let items2 = collect_catalog_items(&catalog2, TAB_VEHICLE, &[], None, |c| {
            sort_key_for_card(c, cache2.get(&normalize_type_id(&c.type_id)).unwrap(), 0)
        });
        assert_eq!(
            items2
                .iter()
                .map(|c| c.type_id.as_str())
                .collect::<Vec<_>>(),
            ["FV", "SREF"]
        );

        assert_eq!(
            build_cameo_title("Grizzly Tank", 700, true, false, "READY"),
            "Grizzly Tank\n$700"
        );
        assert!(!build_cameo_title("Grizzly Tank", 700, true, true, "READY").contains("MTNK"));
    }

    #[test]
    fn csf_uiname_resolves_for_sort_and_hover_not_internal_id() {
        let mut mtnk = card("MTNK", TAB_VEHICLE, true);
        mtnk.cost = 700;
        let mut dest = card("DEST", TAB_VEHICLE, true);
        dest.cost = 1000;
        let catalog = vec![dest.clone(), mtnk.clone()];
        let rules = Ini::parse(
            b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nUIName=Name:MTNK\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nUIName=Name:DEST\n",
        )
        .unwrap();
        let mut csf = HashMap::new();
        csf.insert("name:mtnk".into(), "灰熊坦克".into());
        csf.insert("name:dest".into(), "驱逐舰".into());
        let mut cache = HashMap::new();
        ensure_cameo_rules_meta(&mut cache, &rules, &csf, &catalog);
        let items = collect_catalog_items(&catalog, TAB_VEHICLE, &[], None, |c| {
            sort_key_for_card(c, cache.get(&normalize_type_id(&c.type_id)).unwrap(), 0)
        });
        assert_eq!(
            items.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
            ["MTNK", "DEST"]
        );
        assert_eq!(cache.get("MTNK").map(|m| m.name.as_str()), Some("灰熊坦克"));
        assert_eq!(
            build_cameo_title(&cache["MTNK"].name, 700, true, false, "READY"),
            "灰熊坦克\n$700"
        );
        assert!(!build_cameo_title(&cache["MTNK"].name, 700, true, false, "READY").contains("MTNK"));
    }

    #[test]
    fn catalog_keeps_locked_queued_and_matches_aircraft_queue() {
        let catalog = vec![
            card("ORCA", TAB_AIRCRAFT, false),
            card("MTNK", TAB_VEHICLE, true),
        ];
        let queues = [QueueView {
            tab: TAB_AIRCRAFT,
            head: head("ORCA", 4, 20, false),
            paused: true,
            items: vec!["ORCA".into(), "ORCA".into()],
        }];
        let items = collect_catalog_items(&catalog, TAB_VEHICLE, &queues, None, fallback_sort_key);
        assert_eq!(items.len(), 2);
        assert!(same_type_id(&items[0].type_id, "MTNK"));
        assert!(same_type_id(&items[1].type_id, "ORCA"));

        let orca = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "orca");
        assert!(orca.is_head);
        assert!(orca.paused);
        assert_eq!(orca.queued_count, 2);
        assert!(show_cameo_quantity(orca.queued_count, orca.is_head));

        let mtnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "MTNK");
        assert!(!mtnk.is_head);
        assert_eq!(mtnk.queued_count, 0);
    }

    #[test]
    fn multi_queue_land_naval_pause_and_quantity_isolated() {
        let queues = [
            QueueView {
                tab: TAB_VEHICLE,
                head: head("MTNK", 3, 10, false),
                paused: false,
                items: vec!["MTNK".into(), "MTNK".into(), "HTNK".into()],
            },
            QueueView {
                tab: TAB_VEHICLE,
                head: head("DEST", 7, 14, false),
                paused: true,
                items: vec!["DEST".into(), "DLPH".into()],
            },
        ];
        let mtnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "MTNK");
        let dest = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "DEST");
        let htnk = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "HTNK");
        assert!(mtnk.is_head && !mtnk.paused && mtnk.queued_count == 2);
        assert!(dest.is_head && dest.paused && dest.queued_count == 1);
        assert!(!htnk.is_head && htnk.queued_count == 1);
        let waiting = cameo_queue_overlay(&queues, None, TAB_VEHICLE, "dlph");
        assert_eq!(waiting.queued_count, 1);
        assert!(!waiting.paused && waiting.head.is_none());
        let idle = cameo_queue_overlay(&[], dest.head, TAB_VEHICLE, "MTNK");
        assert!(idle.head.is_none() && !idle.is_head);
        assert!(!show_cameo_quantity(1, true));
        assert!(show_cameo_quantity(1, false));
    }

    #[test]
    fn busy_unlocked_title_keeps_cost_not_locked_mark() {
        // Factory busy / unfunded clears `enabled` while tech gate stays unlocked.
        assert_eq!(
            build_cameo_title("灰熊坦克", 700, true, false, "就绪"),
            "灰熊坦克\n$700"
        );
        assert!(!build_cameo_title("灰熊坦克", 700, true, false, "就绪").contains("未解锁"));
        assert_eq!(
            build_cameo_title("建造场", 0, false, false, "就绪"),
            "建造场 未解锁"
        );
        assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("就绪"));
        assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains('\n'));
    }

    #[test]
    fn uiname_beats_plaintext_name_then_csf_fallback() {
        let rules = Ini::parse(
            b"[MTNK]\nUIName=Name:MTNK\nName=Grizzly Tank\n\
              [DEST]\nName=Destroyer\n\
              [ORCA]\nUIName=Harrier Plain\nName=Harrier\n",
        )
        .unwrap();
        let mut csf = HashMap::new();
        csf.insert("name:mtnk".into(), "灰熊坦克".into());
        assert_eq!(
            techno_display_name(Some(&rules), Some(&csf), "MTNK"),
            "灰熊坦克"
        );
        assert_eq!(
            techno_display_name(Some(&rules), Some(&csf), "DEST"),
            "Destroyer"
        );
        assert_eq!(
            techno_display_name(Some(&rules), Some(&csf), "ORCA"),
            "Harrier Plain"
        );
    }

    #[test]
    fn hold_offset_top_left_with_quantity_and_tip_stays_left_of_card() {
        let (ox, oy) = status_label_offset(60, 48, 32, 10, None);
        assert_eq!((ox, oy), ((60 - 32) / 2, 1));
        let count_x = quantity_label_offset(60, 12).0;
        let (ox_q, oy_q) = status_label_offset(60, 48, 32, 10, Some(count_x));
        // Paused + quantity: HOLD top-left; quantity uses the top-right band.
        assert_eq!((ox_q, oy_q), (2, 1));
        // A long localized word occupies its own row below the count.
        assert_eq!(status_label_offset(60, 48, 50, 10, Some(count_x)), (5, 13));

        assert_eq!(quantity_label_offset(60, 6), (54, 1));
        assert_eq!(quantity_label_offset(60, 12), (48, 1));
        assert_eq!(quantity_label_offset(10, 20), (0, 1));

        // Dual-column cameos live in the sidebar (origin 1134 / 1197); tip pins to
        // battle_w=1112 (sidebar outer edge), never 1128 which would cover chrome.
        const BATTLE_W: i32 = 1112;
        const LEFT_X: i32 = 1134;
        const RIGHT_X: i32 = 1197; // LEFT_X + 60 + 3
        const SHORT_CW: i32 = 72;
        const SHORT_CH: i32 = 13;
        const PAD_X: i32 = 6;
        let short_plate_w = SHORT_CW + PAD_X * 2;

        assert_eq!(hover_tip_right(LEFT_X, BATTLE_W), BATTLE_W);
        assert_eq!(hover_tip_right(RIGHT_X, BATTLE_W), BATTLE_W);
        assert_eq!(hover_tip_right(500, BATTLE_W), 500 - 6);

        let (tx, ty, tw, th) =
            hover_tip_box(LEFT_X, 400, 60, 48, SHORT_CW, SHORT_CH, BATTLE_W, 960);
        assert_eq!(tx + tw, BATTLE_W, "left column hugs sidebar outer edge");
        assert!(tx + tw <= LEFT_X - 6, "left column never covers the icon");
        assert_eq!(tw, short_plate_w, "short tip width follows content + pad");
        assert_eq!(tx, BATTLE_W - short_plate_w);
        assert!(ty >= 8 && ty + th <= 960 - 8);
        assert_eq!(th, SHORT_CH + 4 * 2);

        let (rx, _ry, rw, _rh) =
            hover_tip_box(RIGHT_X, 400, 60, 48, SHORT_CW, SHORT_CH, BATTLE_W, 960);
        assert_eq!(rx + rw, BATTLE_W, "right column hugs the same outer edge");
        assert!(rx + rw <= RIGHT_X - 6, "right column never covers the icon");
        assert_eq!(rw, short_plate_w);
        assert_eq!((rx, rw), (tx, tw), "same short text → identical plate");

        let (lx, _ly, lw, _lh) =
            hover_tip_box(LEFT_X, 400, 60, 48, 260, 40, BATTLE_W, 960);
        assert_eq!(lx + lw, BATTLE_W);
        assert!(lw > tw, "longer content grows leftward");
        assert!(lw <= 280);

        // Cameo already in the battle strip: hug the card, not the sidebar edge.
        let (bx, _by, bw, _bh) =
            hover_tip_box(500, 400, 60, 48, SHORT_CW, SHORT_CH, BATTLE_W, 960);
        assert_eq!(bx + bw, 500 - 6);
        assert_eq!(bw, short_plate_w);
    }

    #[test]
    fn dual_column_page_reaches_last_odd_card() {
        // 5 cards / 4 slots: floor-align would stick at 0 and hide index 4.
        assert_eq!(cameo_page_max_offset(5, 4, 2), 2);
        assert_eq!(clamp_cameo_page_offset(2, 5, 4, 2), 2);
        assert_eq!(clamp_cameo_page_offset(4, 5, 4, 2), 2);
        assert_eq!(cameo_page_max_offset(4, 4, 2), 0);
        assert_eq!(cameo_page_max_offset(7, 4, 2), 4);
        assert_eq!(cameo_page_max_offset(6, 4, 2), 2);
        // Mixed support(3) + production(2) = 5 with 4 slots.
        assert_eq!(cameo_page_max_offset(3 + 2, 4, 2), 2);
    }

    #[test]
    fn ready_and_hold_titles_mark_pause_without_cost_on_support() {
        assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("就绪"));
        assert!(build_cameo_title("灰熊坦克", 700, true, true, "就绪").contains("$700"));
        assert_eq!(
            build_cameo_title("灰熊坦克", 700, true, true, "就绪"),
            "灰熊坦克 就绪\n$700"
        );
        let hold = SupportView {
            key: "Nuke".into(),
            kind: "nuke",
            icon: "nukeicon".into(),
            remaining: 45,
            total: 150,
            ready: false,
            paused: true,
        };
        assert_eq!(
            support_cameo_title(None, None, &hold, "READY", "HOLD"),
            "Nuke\nHOLD 0:03"
        );
        let ready = SupportView {
            key: "ParaDrop".into(),
            kind: "paradrop",
            icon: "paraicon".into(),
            remaining: 0,
            total: 150,
            ready: true,
            paused: false,
        };
        assert_eq!(
            support_cameo_title(None, None, &ready, "READY", "HOLD"),
            "ParaDrop\nREADY"
        );
        assert!(!show_cameo_quantity(1, true));
        assert!(show_cameo_quantity(2, true));
    }

    #[test]
    fn clock_frame_and_support_hover_titles() {
        assert_eq!(cameo_clock_frame(10, 10, 8), 1);
        assert_eq!(cameo_clock_frame(5, 10, 8), 4);
        assert_eq!(cameo_clock_frame(0, 10, 8), 7);
        assert_eq!(cameo_clock_frame(0, 0, 8), 0);

        assert_eq!(format_support_timer(0), "0:00");
        assert_eq!(format_support_timer(1), "0:01");
        assert_eq!(format_support_timer(15), "0:01");
        assert_eq!(format_support_timer(16), "0:02");
        assert_eq!(format_support_timer(15 * 65), "1:05");

        let ready = SupportView {
            key: "ParaDrop".into(),
            kind: "paradrop",
            icon: "paraicon".into(),
            remaining: 0,
            total: 150,
            ready: true,
            paused: false,
        };
        assert_eq!(
            support_cameo_title(None, None, &ready, "就绪", "暂停"),
            "ParaDrop\n就绪"
        );

        let hold = SupportView {
            key: "Nuke".into(),
            kind: "nuke",
            icon: "nukeicon".into(),
            remaining: 45,
            total: 150,
            ready: false,
            paused: true,
        };
        assert_eq!(
            support_cameo_title(None, None, &hold, "就绪", "暂停"),
            "Nuke\n暂停 0:03"
        );

        let charge = SupportView {
            key: "IronCurtain".into(),
            kind: "iron",
            icon: "ironicon".into(),
            remaining: 30,
            total: 150,
            ready: false,
            paused: false,
        };
        assert_eq!(
            support_cameo_title(None, None, &charge, "READY", "HOLD"),
            "IronCurtain\n0:02"
        );
        assert_eq!(cameo_status_word(None, "TXT_READY", "READY"), "READY");
        let mut csf = HashMap::new();
        csf.insert("txt_ready".into(), "就绪".into());
        csf.insert("txt_hold".into(), String::new());
        assert_eq!(cameo_status_word(Some(&csf), "TXT_READY", "READY"), "就绪");
        assert_eq!(cameo_status_word(Some(&csf), "TXT_HOLD", "HOLD"), "HOLD");
    }

    #[test]
    fn cameo_name_prefers_art_cameo_field() {
        let art = Ini::parse(b"[GAPOWR]\nCameo=gapowricon\n[GAAIRC]\nCameo=gaaircicon\n").unwrap();
        let rules = Ini::parse(b"[GARADR]\nImage=GAAIRC\n").unwrap();
        assert_eq!(
            resolve_cameo_shp_name(&art, &rules, "GAPOWR").as_deref(),
            Some("gapowricon.shp")
        );
        assert_eq!(
            resolve_cameo_shp_name(&art, &rules, "GARADR").as_deref(),
            Some("gaaircicon.shp")
        );
    }

    #[test]
    fn strip_keeps_survivors_when_costs_change_and_skips_stable_keys() {
        let mut cheap = card("MTNK", TAB_VEHICLE, true);
        cheap.cost = 500;
        let mut pricey = card("HTNK", TAB_VEHICLE, true);
        pricey.cost = 900;
        let catalog = vec![cheap.clone(), pricey.clone()];
        let mut strips = CameoStripOrder::default();
        let mut key_calls = 0u32;
        let first = reconcile_catalog_items(&mut strips, &catalog, TAB_VEHICLE, &[], None, |c| {
            key_calls += 1;
            fallback_sort_key(c)
        });
        assert_eq!(
            first.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
            ["MTNK", "HTNK"]
        );
        assert!(key_calls > 0);

        // Cost inversion would reorder a full sort; retained strip must not move.
        let mut strips_cost = strips.clone();
        let mut inverted = catalog.clone();
        inverted[0].cost = 2000;
        inverted[1].cost = 100;
        key_calls = 0;
        let stable =
            reconcile_catalog_items(&mut strips_cost, &inverted, TAB_VEHICLE, &[], None, |c| {
                key_calls += 1;
                fallback_sort_key(c)
            });
        assert_eq!(
            stable
                .iter()
                .map(|c| c.type_id.as_str())
                .collect::<Vec<_>>(),
            ["MTNK", "HTNK"]
        );
        assert_eq!(key_calls, 0, "stable membership must not rebuild sort keys");

        // Exact-tie newcomer inserts ahead of the older equal entry.
        let mut tied = card("APOC", TAB_VEHICLE, true);
        tied.cost = 500;
        let grown = vec![cheap.clone(), pricey.clone(), tied.clone()];
        let with_registry = |c: &Card| CameoSortKey {
            registry_index: grown.iter().position(|r| r.type_id == c.type_id).unwrap(),
            ..fallback_sort_key(c)
        };
        let after =
            reconcile_catalog_items(&mut strips, &grown, TAB_VEHICLE, &[], None, with_registry);
        assert_eq!(
            after.iter().map(|c| c.type_id.as_str()).collect::<Vec<_>>(),
            ["APOC", "MTNK", "HTNK"]
        );

        // Prune middle survivor; remaining relative order stays.
        let remaining = [cheap, tied];
        let pruned = reconcile_catalog_items(
            &mut strips,
            &remaining,
            TAB_VEHICLE,
            &[],
            None,
            fallback_sort_key,
        );
        assert_eq!(
            pruned
                .iter()
                .map(|c| c.type_id.as_str())
                .collect::<Vec<_>>(),
            ["APOC", "MTNK"]
        );
    }

    #[test]
    fn tied_cards_follow_registry_admission_even_if_the_catalog_is_alphabetical() {
        let rules = Ini::parse(b"[VehicleTypes]\n0=ZZ\n1=AA\n").unwrap();
        let csf = HashMap::new();
        let mut cards = [card("AA", TAB_VEHICLE, true), card("ZZ", TAB_VEHICLE, true)];
        let mut strips = CameoStripOrder::default();
        for _ in 0..2 {
            let order = reconcile_catalog_items(&mut strips, &cards, TAB_VEHICLE, &[], None, |c| {
                sort_key_for_card(c, &resolve_cameo_rules_meta(&rules, &csf, &c.type_id), 0)
            });
            assert_eq!(order[0].type_id, "AA");
            assert_eq!(order[1].type_id, "ZZ");
            cards.swap(0, 1);
        }
    }

    #[test]
    fn tab_strips_stay_isolated_across_reconcile() {
        let mut strips = CameoStripOrder::default();
        let structures = vec![card("GAPOWR", TAB_STRUCTURES, true)];
        let vehicles = vec![
            card("ORCA", TAB_AIRCRAFT, true),
            card("MTNK", TAB_VEHICLE, true),
        ];
        let _ = reconcile_catalog_items(
            &mut strips,
            &structures,
            TAB_STRUCTURES,
            &[],
            None,
            fallback_sort_key,
        );
        let vehicle_items = reconcile_catalog_items(
            &mut strips,
            &vehicles,
            TAB_VEHICLE,
            &[],
            None,
            fallback_sort_key,
        );
        assert_eq!(
            vehicle_items
                .iter()
                .map(|c| c.type_id.as_str())
                .collect::<Vec<_>>(),
            ["MTNK", "ORCA"]
        );
        assert_eq!(strips.strip(TAB_STRUCTURES), &["GAPOWR".to_string()]);
        assert_eq!(
            strips.strip(TAB_VEHICLE),
            &["MTNK".to_string(), "ORCA".to_string()]
        );
    }
}
