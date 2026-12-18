//! A host-defined non-RTS module has no maps, theaters, economy or UI assets.
use rera21_match::{ClassicOptions, LaunchModule, describe_catalog, launch_with_catalog};
use rera21_profiles::{
    Catalog, GameModule, Profile,
    classic::{ClassicRts, RA2},
};
use serde_json::{Value, json, value::RawValue};

enum TestModule {
    Strategy(ClassicRts),
    Puzzle { columns: u8 },
}

impl GameModule for TestModule {
    fn key(&self) -> &'static str {
        match self {
            Self::Strategy(config) => config.key(),
            Self::Puzzle { .. } => "puzzle",
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PuzzleOptions {
    level: u32,
}

enum TestOptions {
    Classic(ClassicOptions),
    Puzzle(PuzzleOptions),
}

impl LaunchModule for TestModule {
    type Options = TestOptions;

    fn decode_options(&self, raw: &RawValue) -> Result<Self::Options, &'static str> {
        match self {
            Self::Strategy(config) => config.decode_options(raw).map(TestOptions::Classic),
            Self::Puzzle { .. } => serde_json::from_str(raw.get())
                .map(TestOptions::Puzzle)
                .map_err(|_| "invalid_request"),
        }
    }

    fn probe_seed(&self, options: &Self::Options) -> u32 {
        match options {
            TestOptions::Classic(opts) => opts.seed,
            TestOptions::Puzzle(opts) => opts.level,
        }
    }
}

#[test]
fn an_unrelated_game_can_be_registered_by_the_host_without_a_new_launch_branch() {
    let entries = [
        Profile {
            id: RA2.id,
            name: RA2.name,
            revision: RA2.revision,
            module: TestModule::Strategy(RA2.module),
        },
        Profile {
            id: "tiles",
            name: "Tiles",
            revision: 7,
            module: TestModule::Puzzle { columns: 9 },
        },
    ];
    let catalog = Catalog::new(&entries).unwrap();
    let info = describe_catalog(&catalog);
    assert_eq!(info["profiles"][0]["module"], "classic-rts");
    assert_eq!(
        info["profiles"][1],
        json!({
            "id":"tiles","name":"Tiles","revision":7,"module":"puzzle"
        })
    );
    let mut request: Value =
        serde_json::from_str(include_str!("../../../examples/platform.json")).unwrap();
    let send = |request: &Value| {
        launch_with_catalog(&serde_json::to_vec(request).unwrap(), true, &catalog)
    };
    // The legacy default is absent in this host. Never silently choose the first entry.
    assert_eq!(send(&request).events[0]["code"], "unknown_profile");
    request["schemaVersion"] = json!(2);
    request["profileId"] = json!("tiles");
    assert_eq!(send(&request).events[0]["code"], "invalid_request");
    request["gameOpts"] = json!({"level":3});
    let report = send(&request);
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.events[0]["profileRevision"], 7);
    let id = report.events[0]["profileId"].as_str().unwrap();
    let selected = catalog
        .select(id, |p| match p.module {
            TestModule::Puzzle { columns } => Ok(columns),
            TestModule::Strategy(_) => Err("wrong module"),
        })
        .unwrap();
    assert_eq!(*selected.resources(), 9);
    request["profileId"] = json!("ra2");
    assert_eq!(send(&request).events[0]["code"], "invalid_request");
}
