# 160-seat skirmishes and simulation performance

Generated solo skirmishes ran with **one player and 159 AI opponents or allies** in Red Alert 2 and Yuri's Revenge. The session limit is **12 total seats**, including AI. The network evidence covers local replicas. Public matchmaking and multi-device play remain unverified.

[Simulation runs](simulation.csv) · [Per-seat results](seats.csv) · [Pathfinding](pathfinding.csv) · [Client runs](client.csv)

## Seat expansion

| Check | Observed result |
| --- | --- |
| Maps | Stock maps keep their start limits. Checked a two-start map and generated starts for 2, 8, 9, 12, 30, 31, 32, 64, 80, 120, 128, 159 and 160 seats in both modes. Requests for 1 and 161 were rejected. |
| Lobby | Classic layout through eight seats. Larger games use pages, seat lookup, bulk team and difficulty changes, locks and undo. The first 30 colors have names. Further choices use hex values. |
| In-game UI | 13/13 scripted mouse and keyboard checks per mode, from menu through deployment, diplomacy and the final results page. Selling the player's base triggered the results screen. The unattended 18,000-step tests did not reach a natural victory. |
| Persistence | Checked save, restore and rematch. Save format 6 is incompatible with earlier saves. |
| Sessions | Accepted 12 total seats and rejected 13. The 160-seat run is single-player only. |

These captures come from separate UI runs with random map seeds. The final seat was edited manually in the lobby capture.

| Yuri's Revenge · map preview | Red Alert 2 · seats 153–160 | Red Alert 2 · results page 20 |
| --- | --- | --- |
| ![Generated map preview](images/map.png) | ![Last lobby page](images/lobby.png) | ![Last results page](images/results.png) |

### Early AI participation

An early development build kept adding 175 steps per seat to the first team check. At 160 seats the last AI had to wait until step 30,325. Large rosters now distribute those checks within the ordinary opening window. Subsequent intervals still use the difficulty setting in `[General] TeamDelays`. For medium AI the interval is 2,500 steps.

| Observation at step 6,000 | Early 160-seat build | Revised 160-seat build |
| --- | ---: | ---: |
| First deadline range | 2,675–30,325 | 2,675–3,725 |
| AIs past their first deadline in each mode | 20/159 | 159/159 |
| RA2 mobile units produced | 227 | 1,751 |
| Yuri mobile units produced | 260 | 1,653 |

All 159 AIs in each revised run issued their first accepted recruitment request between steps 2,680 and 3,726. The early run recorded deadlines only. Production includes harvesters. Changes to targeting and specialist recruitment also affected production, so these counts cannot isolate the scheduling effect.

## Three optimization batches

1. **AI and occupancy.** Reuse target candidates within a decision phase, invalidate on roster changes, and check current diplomacy and weapons in order. Reduce repeated economy, ore, factory exit and movement occupancy scans.
2. **Pathfinding.** Share coarse route corridors across groups, cache terrain checks over 8×8 blocks with a one-cell border and label connected regions by spans. Preserve dynamic occupancy, slopes, bridges and traffic rules.
3. **Deterministic execution.** On supported multicore native targets, one persistent helper can process independent facility and strategy reads at 2,048 roster entries or more. Results are consumed in fixed order. Combat, production, orders, occupancy changes and random draws stay ordered. Wasm and single-core hosts use the serial path.

### Paired long runs

The baseline `c96acbe` already supports 160 seats. The final build `4869d91` includes all three batches and a position validity correction. The original eight-seat main branch could not run this workload. The table measures the combined change. It does not attribute separate speedups to the three batches.

| Profile | Step P95 ms | Change | Step P99 ms | Process CPU s | Peak RSS MiB | Worst step ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Red Alert 2 | 20.08 → 12.38 | −38.3% | 26.25 → 18.03 | 418.10 → 236.12 | 202.9 → 204.0 | 60.48 → 46.40 |
| Yuri's Revenge | 21.56 → 12.30 | −42.9% | 28.10 → 17.90 | 414.60 → 234.46 | 218.4 → 213.0 | 55.17 → 35.44 |

Both profiles met the 20 ms P99 target. Both missed the 12 ms P95 target. CPU time fell by 43.5% and 43.4% respectively. Red Alert 2 peak memory increased slightly.

- Apple M5 Max, macOS, Release builds, locally installed unmodified game data. Generated inland map `rmg-v1-160-13.rmg`, simulation seed 71, one idle player, 159 medium AIs, 20 teams of eight. No player commands after startup.
- Two 18,000-step runs in each of four processes (two profiles × two revisions), started together after compilation and captures finished. Load varied as processes exited. Two runs on one map do not establish worst-case behavior on other machines.
- Step times include simulation and state projection. Loading, hashing, logging and drawing are outside that timer. Each percentile is the arithmetic mean of the two run percentiles. CPU sums user and system time for the entire process including checks. Peak RSS covers both runs. The CSV records process totals once per pair.

### Pathfinding in isolation

[All eight scenarios](pathfinding.csv) include both the initial run with concurrent compilation and an isolated repeat. Each scenario used 648 calls per version in four rounds of A/B/B/A. Path or component digests matched for all 10,368 calls in the isolated comparison. During compilation four P95 values and all maxima rose. In isolation every P95 fell by 12.6–50.8%, though the slowest mixed-terrain query rose from 1.50 to 1.92 ms.

## Client and image checks

The silent native client ran offscreen at 1280×960 with the same graphics settings, unit counts at startup and AI cadence. Each profile and view used both run orders, A/B then B/A. [Client data](client.csv) separates frame pacing (`clean`), movement orders (`input`) and fixed-step runs (`fixed`). Each had 480 frames per run. Frame interval statistics exclude the first 42 warm-up frames.

| Mode and zoom | Frame interval P95 ms | Input to eligible submission P95 ms |
| --- | ---: | ---: |
| RA2 1× | 13.21 → 13.22 | 13.23 → 13.21 |
| RA2 0.5× | 14.38 → 14.34 | 14.01 → 13.75 |
| Yuri 1× | 13.11 → 13.12 | 13.80 → 13.74 |
| Yuri 0.5× | 13.84 → 13.72 | 14.03 → 14.20 |

All 640 movement probes retained selection, changed at least one selected unit's destination and advanced the simulation. The input measurement runs from the scripted report to the first canvas submission eligible to show the change. It excludes physical mouse and display latency. The 0.17 ms increase in the wide Yuri view warrants a longer follow-up. Frame pacing changed little despite the simulation gains.

Across revisions, 20/20 opening captures and 11/12 later captures matched pixel for pixel. At Yuri step 7,200, **37 of 1,228,800 pixels** differed near the left edge (x 0–5, y 383–400). The 30 on-screen units matched. An offscreen unit near this edge had different health and the two simulations had already diverged. The final build's serial and default runs matched in all 12 image and unit comparisons.

| Yuri step 7,200 · before | Yuri step 7,200 · after |
| --- | --- |
| ![Before optimization](images/yuri-7200-before.png) | ![After optimization and position correction](images/yuri-7200-after.png) |

## Determinism and regression checks

| Scope | Result |
| --- | --- |
| Repeatability per profile | All 18,001 samples including startup and all 160 final seat rows matched across repeat runs. Forced serial and default execution matched on all 10,901 sync and response checks per profile. |
| Local TCP | 12 replica processes, each with two human roles and ten AI seats, stayed in sync for 256 steps. A separate divergent command was detected at step 129. |
| Native and Wasm | 24,606 parsed responses matched across both modes at 1, 2 and 12 human roles over 4,096 steps each. |
| Parallel threshold | 2,053 entities and 12 seats, 128 steps plus startup and four moves. All 133 responses per mode were byte-identical across serial native, default native and Wasm. Repeated independently. |
| Local regression suite | 5,657 passed, 0 failed, 38 ignored. Formatting, native and Wasm lint passed. |

The performance-only revision `f5fa842` matched the baseline terminal sync stamps and all seat rows in both profiles. A separate regression test exposed a distance overflow when a living actor had left the battlefield during an attack. Revision `4869d91` keeps the actor on the living roster and excludes it from spatial targeting, leadership and base anchors until it has a valid position.

That correction changes the match trajectory. With both versions forced to serial execution, sync stamps first changed at RA2 step 9,460 and Yuri step 6,628. Use matching revisions for peers. The [seat table](seats.csv) records both outcomes. A value of −1 for a first check or order means it was unobserved.

Remaining coverage gaps include sustained multi-hour play, physical devices over a lossy network, and full AI visibility into secondary human players' economy and power.

## Reproduce the long run

Use the same local game files for both revisions. Set `GAME_DIR` to the installation directory. Run once per profile at each revision and keep compilation separate from timing.

```sh
RERA21_GAME_DIR="$GAME_DIR" RERA21_SOAK_PROFILE=ra2 RERA21_SOAK_STEPS=18000 \
  cargo test --locked --release -p rera21-desktop mounted_inland_full_roster_is_repeatable -- --ignored --nocapture
```

Change `RERA21_SOAK_PROFILE` to `yuri` for the second ruleset. Set `RERA21_SERIAL_SIM=1` in a fresh process to repeat the final build without the helper. To inspect the map interactively, launch the desktop client with `--profile=ra2 --vanilla --map=rmg-v1-160-13.rmg --seed=71 --direct` or select the Yuri profile.
