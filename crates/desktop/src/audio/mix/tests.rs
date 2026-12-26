use super::*;
#[test]
fn continuation_counts_the_block_prefix_only_in_the_onset_timestamp() {
    assert_eq!(BlockOffset::Pending(180).timing(7), (187, 187));
    assert_eq!(BlockOffset::Rendered(180).timing(7), (7, 187));
    assert_eq!(BlockOffset::Rendered(0).timing(7), (7, 7));
}

#[test]
fn combined_level_quantization_and_spatial_gains() {
    let s = Settings {
        effects: 70,
        voice: 70,
        music: 40,
        ..Settings::default()
    };
    for (value, target) in [
        (volume(s.music, 1.), 0.209411),
        (volume(s.effects, 0.6), 0.227510),
        (volume(s.voice, 0.85), 0.416390),
        (volume(s.voice, 1.), 0.540132),
        (volume(s.effects, 0.65), 0.265461),
    ] {
        assert!((value - target).abs() < 0.00001, "{value} vs {target}");
    }
    assert_eq!(gains(s, Bus::Effects, 0., 0), [0.; 2]);
    let [l, r] = gains(s, Bus::Effects, 1., 40);
    assert!(r > l && l > 0.);
    assert_eq!(gains(s, Bus::Effects, 1., -40), [r, l]);
}
