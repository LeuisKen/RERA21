use super::*;
use crate::library::Library;
use std::path::PathBuf;

#[test]
#[ignore = "requires both game audio libraries in RERA21_ASSETS"]
fn stream_matches_whole_decode_and_buses_have_independent_gain() {
    let mut roots = vec![PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap())];
    if let Some(extra) = std::env::var_os("RERA21_TEST_THEMES") {
        roots.push(extra.into());
    }
    for profile in ["ra2", "yuri"] {
        let lib = Library::open(&roots, profile).unwrap();
        let (catalog, mut bank) = Catalog::load(&lib, profile);
        let idx = rera21_assets::audio::parse_idx(&lib.read("audio.idx").unwrap()).unwrap();
        for clip in &mut bank.clips {
            let decoded = clip
                .decode()
                .unwrap_or_else(|| panic!("{} {}", profile, clip.name));
            assert!(decoded.frames() > 0);
            assert!(Arc::ptr_eq(&decoded, &clip.decode().unwrap()));
            clip.cache = None;
        }
        assert!(idx.iter().all(|item| {
            bank.clips
                .iter()
                .any(|clip| clip.name.eq_ignore_ascii_case(&item.name))
        }));
        let mut buf = [[0.; 2]; 1021];
        if catalog.list.is_empty() {
            assert!(
                !lib.has(if profile == "ra2" {
                    "theme.mix"
                } else {
                    "thememd.mix"
                }),
                "mounted music was not indexed"
            );
        } else {
            let song = &bank.songs[catalog.list[0]];
            let (rate, channels, samples) =
                rera21_assets::audio::decode_wav(&lib.read(&song.name).unwrap()).unwrap();
            assert_eq!(song.hz, rate);
            assert_eq!(song.frames as usize, samples.len() / channels as usize);
            let mut stream = song.open().unwrap();
            let mut at = 0;
            loop {
                buf.fill([0.; 2]);
                let n = stream.render(&mut buf, rate, 1.);
                for frame in &buf[..n] {
                    assert_eq!(
                        *frame,
                        [
                            samples[at] as f32,
                            samples[at + channels as usize - 1] as f32
                        ]
                    );
                    at += channels as usize;
                }
                if n < buf.len() {
                    break;
                }
            }
            assert_eq!(at, samples.len());
            eprintln!(
                "{profile}: {} samples, {} bank clips, {} themes, {} verified frames",
                idx.len(),
                bank.clips.len(),
                catalog.list.len(),
                song.frames
            );
        }
        let current = Arc::new(AtomicUsize::new(usize::MAX));
        let mut m = Mixer::new(
            44100,
            catalog.clone(),
            bank,
            Settings::default(),
            current.clone(),
        );
        let up = catalog.sound("CreditUp").unwrap();
        let down = catalog.sound("CreditDown").unwrap();
        for id in [up, up, down, up] {
            m.handle(Command::Play(Play::ui(id)));
        }
        assert_eq!(m.pending.len(), 2);
        assert!(m.active.is_empty());
        m.handle(Command::ServiceEffects);
        assert_eq!(m.active.len(), 2);
        assert!(m.pending.is_empty());
        m.handle(Command::Play(Play::ui(up)));
        m.handle(Command::Clear);
        m.handle(Command::ServiceEffects);
        assert!(m.active.is_empty());
        m.handle(Command::Play(Play::ui(up)));
        m.handle(Command::StopAt(Origin::Ui));
        m.handle(Command::ServiceEffects);
        assert!(m.active.is_empty());
        let voice = catalog.sound("GIMove").unwrap();
        let click = catalog
            .sound("PlanningModeAdd")
            .or_else(|| catalog.sound("MenuClick"))
            .unwrap();
        let speech = catalog.eva["eva_unitready"][0].unwrap();
        let other = catalog.eva["eva_training"][0].unwrap();
        for _ in 0..12 {
            m.start(Play::ui(voice));
        }
        assert_eq!(m.active.len(), 1);
        m.start(Play::ui(click));
        m.start(Play::ui(speech));
        m.start(Play::ui(other));
        m.start(Play::ui(other));
        assert_eq!(m.active.len(), 3);
        assert_eq!(m.speech.len(), 1);
        m.song(TrackMode::List(0));
        assert_eq!(
            current.load(Ordering::Acquire),
            if catalog.list.is_empty() {
                usize::MAX
            } else {
                0
            }
        );
        let muted = Settings {
            music: 0,
            voice: 0,
            effects: 0,
            ..Settings::default()
        };
        m.handle(Command::Adjust(muted));
        m.mix(&mut buf);
        assert!(buf.iter().all(|pair| *pair == [0.; 2]));
        for (levels, bus) in [
            (
                Settings {
                    effects: 100,
                    ..muted
                },
                Bus::Effects,
            ),
            (
                Settings {
                    voice: 100,
                    ..muted
                },
                Bus::Voice,
            ),
        ] {
            m.handle(Command::Adjust(levels));
            for v in &m.active {
                assert_eq!(
                    v.gain[0] > 0.,
                    (m.catalog.specs[v.play.id].bus == Bus::Effects) == (bus == Bus::Effects)
                );
            }
            assert_eq!(m.music_gain, 0.);
        }
        m.handle(Command::Clear);
        m.handle(Command::Adjust(Settings::default()));
        assert_eq!(current.load(Ordering::Acquire), usize::MAX);
        assert!(m.active.is_empty() && m.speech.is_empty());
        m.handle(Command::Movie(2));
        m.handle(Command::MovieData(1, vec![[99, 99]]));
        m.handle(Command::MovieData(2, vec![[100, -100]]));
        m.handle(Command::MovieEnd(1));
        m.mix(&mut buf);
        assert!(buf[0][0] > 0. && buf[0][0] == -buf[0][1]);
        assert_eq!(buf[1], [0.; 2]);
        m.handle(Command::MovieEnd(2));
        m.start(Play::ui(voice));
        for _ in 0..300 {
            m.mix(&mut buf);
        }
        assert!(m.active.is_empty());
    }
}

#[test]
#[ignore = "requires both profiles in RERA21_ASSETS"]
fn mounted_campaign_emblems_replace_each_other_without_stopping_the_menu() {
    let root = PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
    for profile in ["ra2", "yuri"] {
        let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        let (catalog, bank) = Catalog::load(&lib, profile);
        let mut mixer = Mixer::new(
            44100,
            catalog.clone(),
            bank,
            Settings::default(),
            Arc::default(),
        );
        let count = Arc::default();
        let cue = |name| {
            let id = catalog.sound(name).unwrap();
            assert_eq!(catalog.specs[id].bus, Bus::Voice);
            Command::CampaignEmblem(id, EmblemTicket::acquire(&count))
        };
        let slide = catalog.sound("MenuSlideOut").unwrap();
        mixer.start(Play::ui(slide));
        for name in [
            "AlliedCampaignSelect",
            "SovietCampaignSelect",
            "BootCampSelect",
        ] {
            mixer.handle(cue(name));
            assert_eq!(count.load(Ordering::Acquire), 1);
            assert_eq!(mixer.active.len(), 2);
            assert!(mixer.active.iter().any(|v| v.play.id == slide));
            assert!(
                mixer
                    .active
                    .iter()
                    .any(|v| v.play.origin == Origin::CampaignEmblem
                        && Some(v.play.id) == catalog.sound(name))
            );
        }
        let mut out = [[0.; 2]; 512];
        for _ in 0..300 {
            mixer.mix(&mut out);
        }
        assert_eq!(count.load(Ordering::Acquire), 0);
        mixer.handle(cue("AlliedCampaignSelect"));
        mixer.handle(Command::StopAt(Origin::CampaignEmblem));
        assert_eq!(count.load(Ordering::Acquire), 0);
        mixer.handle(cue("AlliedCampaignSelect"));
        mixer.handle(Command::Adjust(Settings {
            voice: 0,
            ..Settings::default()
        }));
        mixer.mix(&mut out);
        assert_eq!(count.load(Ordering::Acquire), 0);
        mixer.handle(cue("SovietCampaignSelect"));
        assert_eq!(count.load(Ordering::Acquire), 0);
    }
}
