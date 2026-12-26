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

pub(super) fn card_visible(
    card: &Card,
    tab: u8,
    queues: &[QueueView],
    current: Option<&Current>,
) -> bool {
    sidebar_tab(card.tab) == tab
        && (card.unlocked
            || if queues.is_empty() {
                current.is_some_and(|head| same_type_id(&head.type_id, &card.type_id))
            } else {
                type_in_tab_queues(queues, tab, &card.type_id)
            })
}

/// Compare the two type-sorted production catalogs, including inactive tabs.
/// A queued product can retain its button when a prerequisite is lost.
pub(crate) fn new_construction_options(
    old: &[Card],
    old_queues: &[QueueView],
    old_head: Option<&Current>,
    current: &[Card],
) -> bool {
    let mut prior = old.iter().peekable();
    for card in current.iter().filter(|card| card.unlocked) {
        while prior.next_if(|p| p.type_id < card.type_id).is_some() {}
        let Some(prev) = prior.next_if(|p| p.type_id == card.type_id) else {
            return true;
        };
        if !card_visible(prev, sidebar_tab(prev.tab), old_queues, old_head) {
            return true;
        }
    }
    false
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
    let planning_side = rules.get(&id, "AIBasePlanningSide").and_then(parse_ini_i32);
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
    if is_head { queued_count > 1 } else { true }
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
        if t.is_empty() { "READY" } else { t }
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

/// Dual-column page cap: ceil-align so the last (odd) card stays reachable.
pub(super) fn cameo_page_max_offset(total: usize, slots: usize, columns: usize) -> usize {
    if total <= slots || slots == 0 || columns == 0 {
        return 0;
    }
    let min_needed = total - slots;
    min_needed.div_ceil(columns).saturating_mul(columns)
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
        if t.is_empty() { "READY" } else { t }
    };
    let hold_word = {
        let t = hold_label.trim();
        if t.is_empty() { "HOLD" } else { t }
    };
    if item.ready {
        format!("{label}\n{ready_word}")
    } else if item.paused {
        format!(
            "{label}\n{hold_word} {}",
            format_support_timer(item.remaining)
        )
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
    if let Some(csf) = csf
        && let Some(hit) = lookup_csf(csf, &format!("Name:{id}"))
    {
        return hit;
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
    resolve_cameo_field(art_ini, rules_ini, type_id, "Cameo")
}

pub(super) fn resolve_cameo_field(
    art_ini: &Ini,
    rules_ini: &Ini,
    type_id: &str,
    field: &str,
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
        .get(&image, field)
        .or_else(|| alias.as_ref().and_then(|a| art_ini.get(a, field)))
        .or_else(|| art_ini.get(&id, field))
        .unwrap_or("")
        .trim();
    if cameo.is_empty()
        || cameo.eq_ignore_ascii_case("<none>")
        || cameo.eq_ignore_ascii_case("none")
        || cameo.eq_ignore_ascii_case("null")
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
mod tests;
