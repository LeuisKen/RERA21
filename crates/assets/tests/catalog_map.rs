use rera21_assets::catalog::map::{MapHeader, MapKind, MapPolicy, MapRejection};

#[test]
fn custom_policy_accepts_and_rejects_extreme_bounds() {
    let open = MapPolicy {
        min_ini_format: 0,
        min_standard_starts: 0,
        theater_max_tile: Some(0),
    };
    let zero = MapHeader {
        kind: MapKind::Standard,
        ini_format: 0,
        starting_locations: 0,
        max_tile: 0,
    };
    assert_eq!(open.check(zero), Ok(()));
    assert_eq!(
        open.check(MapHeader {
            max_tile: 1,
            ..zero
        }),
        Err(MapRejection::TileSet)
    );

    let strict = MapPolicy {
        min_ini_format: u32::MAX,
        min_standard_starts: 0,
        theater_max_tile: Some(u32::MAX),
    };
    assert_eq!(
        strict.check(MapHeader {
            ini_format: u32::MAX - 1,
            max_tile: u32::MAX,
            ..zero
        }),
        Err(MapRejection::IniFormat)
    );
    assert_eq!(
        strict.check(MapHeader {
            ini_format: u32::MAX,
            max_tile: u32::MAX,
            ..zero
        }),
        Ok(())
    );
}

#[test]
fn multiple_failures_keep_fixed_priority() {
    let policy = MapPolicy {
        min_ini_format: 2,
        min_standard_starts: 4,
        theater_max_tile: None,
    };
    let mut header = MapHeader {
        kind: MapKind::SpecialMission {
            player_layout_valid: false,
        },
        ini_format: 1,
        starting_locations: 0,
        max_tile: 9,
    };
    assert_eq!(policy.check(header), Err(MapRejection::IniFormat));
    header.ini_format = 2;
    assert_eq!(
        policy.check(header),
        Err(MapRejection::SpecialMissionPlayer)
    );
    header.kind = MapKind::Standard;
    assert_eq!(policy.check(header), Err(MapRejection::StartingLocations));
    header.starting_locations = 4;
    assert_eq!(policy.check(header), Err(MapRejection::Theater));
    let with_theater = MapPolicy {
        theater_max_tile: Some(8),
        ..policy
    };
    assert_eq!(with_theater.check(header), Err(MapRejection::TileSet));
    header.max_tile = 8;
    assert_eq!(with_theater.check(header), Ok(()));
}
