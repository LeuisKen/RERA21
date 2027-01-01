//! Two independently initialized desktop matches with a loopback coordinator.
//! The coordinator shares commands only. Neither process receives a map,
//! a roster snapshot or an RNG state from its peer.
use crate::{config::parse_from, library::Library, map_export, scenario};
use rera21_match::battle::BattleResponse;
use rera21_profiles::seats::{Geography, ONLINE_INITIAL_SEATS, RandomMap};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const PEER: &str = "RERA21_REGIONAL_TEST_PORT";
const LIMIT: Duration = Duration::from_secs(120);
const STEPS: u32 = 256;

type Wire = BufReader<TcpStream>;
type Digest32 = [u8; 32];
type Opening = (Digest32, u32, i32, i32);
type Samples = Vec<(u64, Digest32)>;

fn recipes() -> [RandomMap; 3] {
    [
        (71, Geography::River),
        (197, Geography::Islands),
        (9001, Geography::Continent),
    ]
    .map(|(seed, geography)| RandomMap {
        geography,
        snow: geography == Geography::Islands,
        hills: 2,
        towns: 2,
        population: true,
        technology: 2,
        ..RandomMap::new(ONLINE_INITIAL_SEATS, seed)
    })
}

fn channel(socket: TcpStream) -> Wire {
    // Accepted streams can inherit the listener's nonblocking mode.
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    socket.set_write_timeout(Some(LIMIT)).unwrap();
    BufReader::new(socket)
}

fn send(socket: &mut Wire, packet: &impl Serialize) {
    let mut body = serde_json::to_vec(packet).unwrap();
    body.push(b'\n');
    socket.get_mut().write_all(&body).unwrap();
}

fn receive<T: DeserializeOwned>(socket: &mut Wire) -> T {
    let mut line = String::new();
    socket.read_line(&mut line).unwrap();
    serde_json::from_str(&line).expect("missing or invalid test packet")
}

fn fingerprint(lib: &Library, recipe: RandomMap) -> Digest32 {
    // Keep the title fixed so a mismatched digest requires different content.
    let scene = scenario::generate(lib, &recipe.name()).unwrap();
    let bytes = map_export::encode(
        &scene.map,
        &scene.preview,
        &scene.terrain,
        &scene.occupants,
        "Skirmish",
    )
    .unwrap();
    Sha256::digest(bytes).into()
}

fn replay(mut socket: Wire) {
    let root = std::env::var_os("RERA21_GAME_DIR").expect("set RERA21_GAME_DIR");
    let mismatched: bool = receive(&mut socket);
    for profile in ["ra2", "yuri"] {
        let mut lib = Library::open(&[std::path::PathBuf::from(&root)], profile).unwrap();
        for recipe in recipes() {
            let args = [
                "--direct".to_owned(),
                format!("--profile={profile}"),
                format!("--map={}", recipe.name()),
                "--seed=71".to_owned(),
            ];
            let mut cfg = parse_from(args, Some(root.clone())).unwrap();
            lib.select_side(cfg.faction).unwrap();
            let digest = fingerprint(&lib, recipe);
            let contrast = if mismatched {
                fingerprint(
                    &lib,
                    RandomMap {
                        seed: recipe.seed ^ 1,
                        ..recipe
                    },
                )
            } else {
                digest
            };
            send(&mut socket, &contrast);

            // Two players and ten computers, with random countries and colors.
            cfg.setup.lan_humans = 0b11;
            cfg.setup.rows[1].cpu = 0;
            let loaded = scenario::load_with_roster(&mut lib, &mut cfg, |req| {
                assert!(req.online);
                assert_eq!(req.skirmish_seats.len(), ONLINE_INITIAL_SEATS);
                assert_eq!(req.skirmish_seats.iter().filter(|s| s.cpu == 0).count(), 2);
            })
            .unwrap();
            let mut session = loaded.session;
            let mut state = loaded.state;
            let BattleResponse::State { units, .. } = &state else {
                panic!("missing opening");
            };
            let vehicle = units
                .iter()
                .find(|u| u.side == 0 && u.kind == scenario::KIND_TANK)
                .unwrap();
            let (id, x, y) = (vehicle.id, vehicle.x, vehicle.y);
            send(&mut socket, &(digest, id, x, y));
            let orders: Vec<(u32, Value)> = receive(&mut socket);
            let mut tape = Samples::with_capacity(STEPS as usize + 1);
            let mut visible = Vec::new();
            let mut moved = false;
            for t in 0..=STEPS {
                if t > 0 {
                    for (at, order) in &orders {
                        if *at == t {
                            let reply = session.handle(&serde_json::to_vec(order).unwrap());
                            assert!(
                                matches!(reply, BattleResponse::State { .. }),
                                "order {order} rejected at {t}"
                            );
                        }
                    }
                    state = session.step_while(1, &[], || true);
                }
                let BattleResponse::State { tick, units, .. } = &state else {
                    panic!("invalid step {t}")
                };
                assert_eq!(*tick, t);
                moved |= units.iter().any(|u| u.id == id && (u.x, u.y) != (x, y));
                visible.clear();
                serde_json::to_writer(&mut visible, &state).unwrap();
                tape.push((
                    session.sync_stamp().unwrap(),
                    Sha256::digest(&visible).into(),
                ));
                let _ = session.drain_life_events();
                session.finish_feedback_frame();
            }
            assert!(moved, "no movement in {profile} {}", recipe.name());
            assert_eq!(session.skirmish_census().len(), ONLINE_INITIAL_SEATS);
            send(&mut socket, &tape);
        }
    }
}

struct Runner(Child);

impl Drop for Runner {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn start_peer(contrast: bool) -> (Runner, Wire) {
    let listen = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listen.set_nonblocking(true).unwrap();
    let path = module_path!().split_once("::").unwrap().1;
    let mut child = Runner(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "--ignored",
                "--nocapture",
                &format!("{path}::mounted_regional_peer_replay"),
            ])
            .env(PEER, listen.local_addr().unwrap().port().to_string())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + LIMIT;
    loop {
        match listen.accept() {
            Ok((stream, _)) => {
                let mut socket = channel(stream);
                send(&mut socket, &contrast);
                return (child, socket);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline && child.0.try_wait().unwrap().is_none(),
                    "peer unavailable"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("cannot accept peer: {error}"),
        }
    }
}

#[test]
#[ignore = "requires both RERA21_GAME_DIR profiles and two local TCP peers"]
fn mounted_regional_peer_replay() {
    if let Ok(port) = std::env::var(PEER) {
        let addr = (Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap());
        return replay(channel(
            TcpStream::connect_timeout(&addr.into(), LIMIT).unwrap(),
        ));
    }
    let (mut left, mut a) = start_peer(false);
    let (mut right, mut b) = start_peer(true);
    for profile in ["ra2", "yuri"] {
        for recipe in recipes() {
            let name = recipe.name();
            let original: Digest32 = receive(&mut a);
            assert_ne!(
                original,
                receive::<Digest32>(&mut b),
                "map change missed: {profile} {name}"
            );
            let opening: Opening = receive(&mut a);
            assert_eq!(
                opening,
                receive::<Opening>(&mut b),
                "{profile} {name} opening"
            );
            let (map, id, x, y) = opening;
            assert_eq!(map, original);
            let commands = [
                (1, json!({"op":"move","ids":[id],"x":x+4,"y":y+2})),
                (37, json!({"op":"stop","ids":[id]})),
                (70, json!({"op":"move","ids":[id],"x":x,"y":y})),
            ];
            send(&mut a, &commands);
            send(&mut b, &commands);
            let x: Samples = receive(&mut a);
            let y: Samples = receive(&mut b);
            assert_eq!(x.len(), STEPS as usize + 1);
            assert_eq!(x.len(), y.len());
            for (step, (host, peer)) in x.iter().zip(&y).enumerate() {
                assert_eq!(host, peer, "{profile} {name} step {step}");
            }
            eprintln!(
                "{profile} {name} map={:02x?} altered-seed=detected steps={STEPS} last={:016x}",
                &map[..8],
                x.last().unwrap().0
            );
        }
    }
    for worker in [&mut left, &mut right] {
        assert!(worker.0.wait().unwrap().success());
    }
}
