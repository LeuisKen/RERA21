//! Shared platform handoff. This entry point never initializes a lobby.
use http::Uri;
use rera21_profiles::{Catalog, GameModule, classic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

pub mod battle;
pub mod clock;
pub mod lan_order;
pub mod mission;
#[cfg(feature = "parallel-diagnostics")]
pub mod parallel_replay;
pub mod rules;

// Session bindings / feedback / field hosts live under `battle`
// and are driven from the native match entry (`BattleSession`). Launch / probe
// paths above stay platform-only and do not tick the live battle.

#[cfg(target_arch = "wasm32")]
mod wasm;

#[cfg(all(target_arch = "wasm32", feature = "web-threads"))]
pub use wasm_bindgen_rayon::init_thread_pool;

pub const MAX_INPUT: usize = 65_536;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Launch<'a> {
    schema_version: u32,
    #[serde(default, deserialize_with = "explicit_profile")]
    profile_id: Option<String>,
    mode: Mode,
    game_id: String,
    timestamp: u64,
    host_mode: bool,
    player_name: String,
    gserv_url: String,
    #[serde(borrow, default, deserialize_with = "options_object")]
    game_opts: Option<&'a RawValue>,
}

// A missing key denotes a legacy request. An explicit null is never a profile.
fn explicit_profile<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Probe,
    Online,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClassicOptions {
    pub map_id: String,
    pub seed: u32,
    /// Skirmish opening credits. Omitted → profile `OpeningDefaults::default_credits`.
    #[serde(default)]
    pub credits: Option<u32>,
    /// Escort / mobile starting count. Omitted → profile default.
    #[serde(default, rename = "unitCount")]
    pub unit_count: Option<u32>,
    /// Local / test pause latch. Omitted → profile `allow_pause`.
    #[serde(default, rename = "allowPause")]
    pub allow_pause: Option<bool>,
    /// Optional seat drafts: `[side, team, cpu, country, color, start]`.
    /// Omitted / empty → host supplies seats via StartRequest.
    #[serde(default)]
    pub seats: Vec<[u8; 6]>,
}

/// Parse module-specific options once at the boundary, before preparing a match.
/// Only stable error codes may be returned to the platform.
pub trait LaunchModule: GameModule {
    type Options;
    fn decode_options(&self, raw: &RawValue) -> Result<Self::Options, &'static str>;

    fn probe_seed(&self, _options: &Self::Options) -> u32 {
        0
    }
}

impl LaunchModule for classic::ClassicRts {
    type Options = ClassicOptions;

    fn decode_options(&self, raw: &RawValue) -> Result<ClassicOptions, &'static str> {
        let opts: ClassicOptions =
            serde_json::from_str(raw.get()).map_err(|_| "invalid_request")?;
        if !self.opening.validate_map_id(&opts.map_id) {
            return Err("invalid_map");
        }
        if let Some(credits) = opts.credits
            && !self.opening.validate_credits(credits)
        {
            return Err("invalid_credits");
        }
        if let Some(units) = opts.unit_count
            && !self.opening.validate_unit_count(units)
        {
            return Err("invalid_unit_count");
        }
        use rera21_profiles::seats::{
            COLOR_COUNT, INLAND_SUFFIX, RANDOM_COLOR, SIDE_SLOTS, SOLO_MAX_SEATS, SessionKind,
            inland_recipe, row_for_side, team_limit,
        };
        let recipe = inland_recipe(&opts.map_id);
        if recipe.is_none() && opts.map_id.ends_with(INLAND_SUFFIX) {
            return Err("invalid_map");
        }
        let classic = self.opening.max_seats as usize;
        let map = recipe.map_or(classic, |(count, _)| count);
        let humans = SessionKind::Online.capacity(map, map);
        let mut seen = [false; SIDE_SLOTS];
        let mut starts = [false; SOLO_MAX_SEATS + 1];
        let mut colors = [false; COLOR_COUNT];
        if opts.seats.len() > map {
            return Err("invalid_seats");
        }
        for &[side, team, cpu, country, color, start] in &opts.seats {
            if row_for_side(side).is_none_or(|i| i >= map || (cpu == 0 && i >= humans))
                || std::mem::replace(&mut seen[side as usize], true)
                || team as usize > team_limit(map)
                || cpu > 3
                || (side == 0 && cpu != 0)
                || usize::from(start) > map
                || (start != 0 && std::mem::replace(&mut starts[usize::from(start)], true))
            {
                return Err("invalid_seats");
            }
            if !self.opening.validate_country(country) {
                return Err("invalid_country");
            }
            let color_limit = if map > classic {
                COLOR_COUNT
            } else {
                usize::from(self.opening.color_count)
            };
            let random =
                color == RANDOM_COLOR || (map <= classic && color == self.opening.color_count);
            if !random
                && (usize::from(color) >= color_limit
                    || std::mem::replace(&mut colors[usize::from(color)], true))
            {
                return Err("invalid_color");
            }
        }
        if !opts.seats.is_empty() && !seen[0] {
            return Err("invalid_seats");
        }
        Ok(opts)
    }

    fn probe_seed(&self, options: &ClassicOptions) -> u32 {
        options.seed
    }
}

impl ClassicOptions {
    /// Build an [`crate::battle::OpeningRequest`] from platform options + profile policy.
    pub fn opening_request(
        &self,
        module: &classic::ClassicRts,
        start_count: u8,
    ) -> crate::battle::OpeningRequest {
        let opening = module.opening;
        let credits = self.credits.unwrap_or(opening.default_credits);
        let unit_count = self
            .unit_count
            .map(|n| opening.clamp_unit_count(n))
            .unwrap_or(opening.default_unit_count);
        let allow_pause = self.allow_pause.unwrap_or(opening.allow_pause);
        let seats = self
            .seats
            .iter()
            .map(|s| crate::battle::SeatDraft {
                side: s[0],
                team: s[1],
                cpu: s[2],
                country: s[3],
                color: s[4],
                start: s[5],
            })
            .collect();
        crate::battle::OpeningRequest {
            map: crate::battle::MapOverride::new(self.map_id.clone(), opening.map_rules_overlay),
            budget: crate::battle::OpeningBudget {
                credits: opening.clamp_credits(credits),
                unit_count,
            },
            seats,
            country_count: opening.country_count,
            start_count,
            color_count: if start_count > opening.max_seats {
                rera21_profiles::seats::COLOR_COUNT as u8
            } else {
                opening.color_count
            },
            allow_pause,
        }
    }
}

// Keep the original bytes so the selected module can detect duplicate fields.
fn options_object<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<&'de RawValue>, D::Error> {
    let raw = <&RawValue>::deserialize(input)?;
    if !raw.get().starts_with('{') {
        return Err(serde::de::Error::custom("expected gameOpts object"));
    }
    Ok(Some(raw))
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.trim() == value
        && !value.contains(char::is_control)
}

impl Launch<'_> {
    fn profile_key(&self) -> Result<&str, &'static str> {
        match (self.schema_version, self.profile_id.as_deref()) {
            (1, None) => Ok(classic::YURI.id),
            (1, Some(_)) => Err("invalid_request"),
            (2, None) => Err("missing_profile"),
            (2, Some(id)) => Ok(id),
            _ => Err("unsupported_version"),
        }
    }

    fn validate(&self) -> Result<(), &'static str> {
        if !(1..=9_007_199_254_740_991).contains(&self.timestamp) {
            return Err("invalid_timestamp");
        }
        if !label(&self.player_name) {
            return Err("invalid_player");
        }
        let endpoint = self
            .gserv_url
            .parse::<Uri>()
            .map_err(|_| "invalid_endpoint")?;
        let authority = endpoint.authority().ok_or("invalid_endpoint")?;
        if !matches!(endpoint.scheme_str(), Some("ws" | "wss"))
            || authority.as_str().contains('@')
            || authority.host().is_empty()
            || (authority.as_str() != authority.host()
                && !matches!(authority.port_u16(), Some(1..)))
            || self.gserv_url.contains(['?', '#'])
        {
            return Err("invalid_endpoint");
        }
        if self.host_mode && self.game_opts.is_none() {
            return Err("missing_game_opts");
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub exit_code: u8,
    pub events: Vec<Value>,
}

impl Report {
    pub fn error(exit_code: u8, code: &'static str, id: Option<&str>) -> Self {
        Self {
            exit_code,
            events: vec![json!({"event":"error", "gameId":id, "code":code})],
        }
    }
}

/// Describe registered choices, independent of mounted assets and online availability.
pub fn list_profiles() -> Value {
    describe_catalog(&classic::builtins())
}

pub fn describe_catalog<M: GameModule>(catalog: &Catalog<'_, M>) -> Value {
    let profiles: Vec<_> = catalog
        .entries()
        .iter()
        .map(|p| {
            json!({
                "id": p.id, "name": p.name, "module": p.module.key(), "revision": p.revision
            })
        })
        .collect();
    json!({"schemaVersion": 2, "profiles": profiles})
}

pub fn launch(input: &[u8], check_only: bool) -> Report {
    launch_with_catalog(input, check_only, &classic::builtins())
}

/// No raw input or parser diagnostics are echoed to the platform.
pub fn launch_with_catalog<M: LaunchModule>(
    input: &[u8],
    check_only: bool,
    catalog: &Catalog<'_, M>,
) -> Report {
    if input.len() > MAX_INPUT {
        return Report::error(2, "input_too_large", None);
    }
    if input.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Report::error(2, "invalid_request", None);
    }
    let Ok(request) = serde_json::from_slice::<Launch>(input) else {
        return Report::error(2, "invalid_request", None);
    };
    let id = request.game_id.as_str();
    if !label(id) {
        return Report::error(2, "invalid_game_id", None);
    }
    let key = match request.profile_key() {
        Ok(key) => key,
        Err(code) => return Report::error(2, code, Some(id)),
    };
    let Some(profile) = catalog.resolve(key) else {
        return Report::error(2, "unknown_profile", Some(id));
    };
    if let Err(code) = request.validate() {
        return Report::error(2, code, Some(id));
    }
    let options = match request
        .game_opts
        .map(|raw| profile.module.decode_options(raw))
        .transpose()
    {
        Ok(value) => value,
        Err("invalid_request") => return Report::error(2, "invalid_request", None),
        Err(code) => return Report::error(2, code, Some(id)),
    };
    let mut report = if check_only {
        Report {
            exit_code: 0,
            events: vec![json!({"event":"validated", "gameId":id})],
        }
    } else {
        match request.mode {
            Mode::Probe => {
                let seed = options.as_ref().map_or(0, |o| profile.module.probe_seed(o));
                run_probe(&request, seed)
            }
            // Only a real Session bound to this profile may emit online lifecycle events.
            Mode::Online => return Report::error(3, "session_unavailable", Some(id)),
        }
    };
    if request.schema_version == 2 {
        for event in &mut report.events {
            event["profileId"] = json!(profile.id);
            event["profileRevision"] = json!(profile.revision);
        }
    }
    report
}

fn run_probe(request: &Launch<'_>, seed: u32) -> Report {
    // A transport smoke test. The checksum has no game or security semantics.
    let frames = 1024;
    let mut checksum = seed;
    for tick in 0..frames {
        for byte in rera21_probe::sample(tick).to_bytes() {
            checksum = checksum.wrapping_mul(31).wrapping_add(u32::from(byte));
        }
    }
    Report {
        exit_code: 0,
        events: vec![
            json!({"event":"probe-started", "gameId":request.game_id, "hostMode":request.host_mode}),
            json!({"event":"probe-ended", "gameId":request.game_id, "frames":frames, "checksum":checksum}),
        ],
    }
}
