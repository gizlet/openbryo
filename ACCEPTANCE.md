# Verifying a development build

Keep game files, generated packs, saves, logs, input recordings and screenshots outside the checkout. Use a fresh output directory per run. The tools run locally and never upload those files.

## Build and prepare data

Use one commit and one data set per comparison. The `DATA` variable below points to a user-provided PC Data directory. `RUNS` points to a writable workspace with room for the pack, isolated profiles and evidence. On macOS, install SDL2 and use an active graphical login for controller and frame runs.

For backward compatibility checks, point `OPENBRYO_PACK_V13`, `OPENBRYO_PACK_V17`, `OPENBRYO_PACK_V18`, `OPENBRYO_PACK_V25` and `OPENBRYO_PACK_V29` at the corresponding private pack roots before running the commands below. The first three exercise the historical index decoders in the workspace tests. The last two exercise installed assets in the component suite. A configured directory must contain the requested version. An unset variable leaves that sample untested. `OPENBRYO_M11_LEGACY_PACK` remains an alias for v25.

```sh
export GIT_SHA="$(git rev-parse HEAD)"
cargo test --locked --workspace --release
python3 -B scripts/test_acceptance.py
cargo build --locked --release -p openbryo-app
BIN="${CARGO_TARGET_DIR:-target}/release/openbryo"
"$BIN" pack --input "$DATA" --output "$RUNS/packed" \
  --preset all-worlds --mode standalone --include-music all --radio-mode all \
  --voice-budget-mb 0 --pack-sfx --max-archive-mb 128 \
  --max-tex 512 --pbr-maps glow --lod-ratio 0.65
python3 -B scripts/verify_cells.py "$RUNS/packed"
```

For a translated master, supply `--esm` with its path at pack time. Use `--lang zh` or `--lang en` on the acceptance runner to choose the interface language independently of the master. A zero voice budget selects all matched voices up to the writer's 1.5 GiB limit. Record the actual written counts, missing and undecodable assets and any truncated archives. A larger texture limit cannot restore detail absent from the input. Verify movies and DLC separately with the relevant source files.

Use raw data or a fresh v35 bake for campaign acceptance. Verify `door_bases.bin`, `patrol.bin`, `destruction.bin`, `package_dialogue.bin` and `shared_infos.bin` in the core directory. The last two store dialogue package targets and ordered memberships for responses shared by several topics. A response keeps one voice and one SayOnce identity across its memberships. The faction runner requires all five nonempty tables and records their digests. The runtime verifies their checksums against the installed index. The patrol file preserves marker result scripts, actor links and repeat flags. The door file maps each placed door to its exact script-bearing base, including doors with identical localized names. The runtime validates these rows against the destinations in the index. v35 stores the conditions, completion flags, journal text and scripts of each quest stage entry independently. Each objective target can have its own alternatives, and quest-wide speaker conditions apply in addition to the reply's conditions. Earlier indexes flatten mutually exclusive outcomes and can grant conflicting rewards. The script director component checks the actual branches and skips that check on legacy data. `OPENBRYO_ESM=/path/to/FalloutNV.esm cargo test -p openbryo-app --bin openbryo master_and_encoded_index_agree_on_every_quest_entry -- --ignored --nocapture` compares every source quest stage to its decoded index and exercises both copies in isolation.

Install a v35-capable runtime before switching data. Keep the previous pack and saves for rollback. The runtime reads v13–34 but cannot recover fields absent from an older bake. v34 introduced NPC and creature death-item lists (`INAM`) and placed talking activators in baked scenes. For example, v33 introduced terminal result operands, menu and message conditions, race flags and actor seek directories. Some v33 indexes have an optional `OBEMO01` response table. Without it, the corresponding emotion queries remain unavailable. Rebuild from the original assets to exercise the complete data path.

## Isolated world and dialogue checks

Use raw input and repeat with a fresh standalone bake. Packs created before scripted placements were retained can have the same v35 number but lack both linked objects.

```sh
OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app \
  --test linked_devices -- --ignored --nocapture
OPENBRYO_DATA="$RUNS/packed" OPENBRYO_BALLAST_SAVE="$BEFORE_DEPLOYMENT" \
  cargo test --locked --release -p openbryo-app --test linked_devices -- --ignored --nocapture
```

For the second run, set `BEFORE_DEPLOYMENT` to an unmodified save with objective 40 of VMS15 active, both ballasts and the detonator. The test reads the save and uses its inventory. Without a save, it constructs a test inventory after checking that an empty one cannot activate the devices. Both runs load two tiles directly, decline the first prompt, confirm both placements, round-trip the state through save serialization and test the firing trigger on both sides of its boundary. They also check the moving model's sampled transforms after the firing event and one positioned sound request. Use a current bake with embedded controller tracks. Dive controls, rendered motion, audible playback and campaign progression require separate controller runs.

The following opt-in checks exercise the installed tables, three streamed neighborhoods, the museum patrol and water breathing. Set `MUSEUM_ARRIVAL` to a save taken inside the museum before the tour. Reuse the pre-deployment save with its original outfit for the breath check. Keep those files read-only.

```sh
OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app \
  --bin openbryo route_metadata_resolves_in_the_user_data -- --ignored --nocapture
OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-pack \
  --lib streaming_chunks_match_complete_tiles -- --ignored --nocapture
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" \
  OPENBRYO_MUSEUM_SAVE="$MUSEUM_ARRIVAL" OPENBRYO_REBREATHER_SAVE="$BEFORE_DEPLOYMENT" \
  cargo test --locked --release -p openbryo-app --test patrol_tour --test water_breathing \
  -- --ignored --nocapture --test-threads=1
```

Use `OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app --test solid_hits -- --ignored --nocapture` and repeat on raw data. This isolated test traces each shot against the installed collision geometry and checks the three independently linked electrical devices. Each placement must use its own authored health thresholds, run its script once and disable its own linked effect. A fresh bake stores these profiles and reference links in `destruction.bin`.

Run `OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app --test destruction -- --ignored --nocapture --test-threads=1` to compare the vault and the car at Hunter's Farm. The car test requires a fresh `OBDST02` table. It checks the owning cell, surface hit, timed damage and suspension when the collision unloads. `OBDST01` only covers persistent placements. The split mount must preserve all three collections of profiles, persistent placements and temporary placements.

Use a fresh full bake for loose paper and holodisk pickups. Some older v35 cells rendered notes as static decoration. `OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app --test note_coverage -- --ignored --nocapture` compares the modeled placements from the original master against the installed scenes. `OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app --bin openbryo placed_note_tests -- --ignored --nocapture` checks pickup rays, visibility, ownership and Pip-Boy entries. The `physical_notes` test target separately exercises notebook transfers and container depletion.

For the physical door checks, export four saves from ordinary play. Keep the original files and use the same saves on the source data and the standalone pack.

| Environment variable | Save location and progress |
| --- | --- |
| `OPENBRYO_STATION_SAVE` | Return to the weather station from the vault after opening the hatch |
| `OPENBRYO_LIFT_SAVE` | Lucky 38 casino after Victor retires |
| `OPENBRYO_PRIVATE_LIFT_SAVE` | Penthouse just after the second terminal unlocks the private elevator |
| `OPENBRYO_GOMORRAH_SAVE` | Gomorrah main floor after House or the NCR sends the Courier to the receptionist, with VMS21 objective 1 displayed |

Run `OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app --bin openbryo door_state_tests:: -- --ignored --nocapture --test-threads=1`. Each lift must offer the correct localized destination on the current floor, and the door script must request its original landing. The Gomorrah check covers main → suites → main → lower → main. The controller run separately verifies the room key, journal and stairs.

For an isolated check of both Gomorrah exits, set `OPENBRYO_GOMORRAH_REPORT_SAVE` to a main-floor save with objective 62 pending and weapons still held by the entrance guard. Run `OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app --bin openbryo hotel_exit_tests:: -- --ignored --nocapture --test-threads=1` on each data root. Each door gets a fresh copy of the state and a test player facing its prompt. Check the equipment transfer, the original Strip destination and the absence of a second door request during the guard's cleanup timer. This test ends before travel. On both the House and NCR controller routes, compare the logged checkroom deposits and returns on live input and replay. The office weapon locker is a separate inventory.

To verify furniture scripts on each data root, set `OPENBRYO_GOMORRAH_REPORT_SAVE` to a casino save with VMS21 objective 62 displayed and unfinished, all four thermite placements, and Speech 80 or higher. Run `OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app --bin openbryo furniture_event_tests:: -- --ignored --nocapture --test-threads=1`. The meeting fixture selects the offered replies through objective 66 and places the test player inside the office, facing the couch. It checks that the escort reaches the office using ordinary swing doors, the same interaction ray acquires the couch only after the original dialogue, and the furniture script disables controls and releases them after its timer. The fixture waits for the timer before opening Sal's queued greeting and checking his offered reply. The separate bed check cancels a sleep menu and checks only the activated bed's script state. Keep this component evidence distinct from the controller's route to the office.

For the Hidden Valley escort, take an autosave earned on first entering HiddenValleyBunker1 on an assigned route. Run `OPENBRYO_DATA="$DATA" OPENBRYO_ESCORT_SAVE="$BUNKER_ENTRY" cargo test --locked -p openbryo-app --bin openbryo valley_escort_tests:: -- --ignored --nocapture` on raw data and a fresh standalone pack containing `dialogue_areas.bin`. This optional table retains the listener's PLD2 separately from the speaker's PLDT. Older installations remain readable but lack that constraint. The isolated test positions the player outside and inside the original trigger, checks cancellation and retry, then verifies the timed transfer to the Elder's room, controls and inventory custody. It does not count toward the continuous route.

For Hidden Valley, use two saves from before the Courier's first visit, while Still in the Dark is at stage 0. Set `OPENBRYO_BEFORE_VALLEY_SAVE` to a save with no assignment. Set `OPENBRYO_VALLEY_SAVE` to one with a displayed and unfinished assignment from House (VMQHouse5 60), Caesar (VMQ02 70), Moore (VMQ05 50) or Yes Man (VMQYesMan02 100). Run `OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app --bin openbryo valley_gate_tests:: -- --ignored --nocapture --test-threads=1` on each data root. The road test uses the assigned save and the exterior tile. Verify the reticle hits the unlocked fence gate and the player can only cross its plane once its opening animation clears the collider. The two admission tests read the original saves and load the foyer directly. The first door should unlock on load in both cases. Only an assigned visit should relock it, call the guards and disable the intercom on entry. Run either check on its own with the filter `unassigned_first_visit_leaves` or `assigned_first_visit_calls` when only one save is available.

To check the dam's activation prompts and scripted calls separately, export `OPENBRYO_DATA` and use `cargo test --locked --release -p openbryo-app --bin openbryo activation_tests:: -- --ignored --nocapture --test-threads=1`. Use source archives with an optional `OPENBRYO_ESM` translated master, or a standalone pack baked with placement-specific `REFR::XATO` actions. Unset `OPENBRYO_ESM` for standalone verification. An older pack can load while lacking the control panel's original activation text.

The two placement checks need no save. Use the filters `authored_activation_prompt_survives` and `panel_load_script_blocks` individually to run them without the following dialogue test. The dialogue fixture reads three distinct saves and verifies the original bytes afterwards.

| Environment variable | Required state before the final battle |
| --- | --- |
| `OPENBRYO_HOUSE_SAVE` | House route after the Fort upgrade, with House III in the log |
| `OPENBRYO_INDEPENDENT_SAVE` | Independent route after the Fort upgrade |
| `OPENBRYO_PRE_UPGRADE_SAVE` | Independent route before the upgrade, with Change in Management in the log |

For each fixture, the test executes the original battle stage 10 result script in its own copy of that save and loads the control room directly. It checks the actual trigger and panel, the remote greeting, offered choices and the eastern or western switch. It also encodes the same scenes as OBCELL and repeats the checks. These are component results only. Campaign acceptance requires a separate unbroken New Game recording and independent replay.

To exercise the control-room panel in isolation, pass an original save with an active request from the Independent, Legion or NCR route. Use `OPENBRYO_CONTROL_SAVE="$CASINO_ARRIVAL" OPENBRYO_DATA="$DATA" cargo test --locked --release -p openbryo-app --test control_room -- --ignored --nocapture` and repeat with the standalone pack. This loads the room directly. The actor's load script must enable the first offer. The confirmation starts the original timer, and the interface command must remain hidden until that timer opens the second menu. Verify the selected route's objective, the live actor and the source save afterwards. The elevator, security and journey still require a separate controller run.

To check the crossing separately, set `OPENBRYO_FERRY_SAVE` to a save made after the invitation while VMQ02 objective 1 is still active. Run `cargo test --locked --release -p openbryo-app --test river_crossing -- --ignored --nocapture` with that variable and `OPENBRYO_DATA` set. The check loads the departure area directly, selects the boatman's offered reply, follows the destination requested by his quest and checks that entering the trigger advances the objective once. It does not cover the walk to the dock.

To include the NCR dialogue from the school and check the shared House offers, set `SCHOOL_ARRIVAL` to an earned VMS29 objective 10 save before the first conversation. Omit `OPENBRYO_KING_SAVE` for the constructed stage fixture only. `OPENBRYO_LOCALIZED_ESM` adds an independent check of the translated master when available.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" OPENBRYO_KING_SAVE="$SCHOOL_ARRIVAL" \
  cargo test --locked --release -p openbryo-app --test dialogue_package --test shared_infos \
  -- --ignored --nocapture --test-threads=1
```

To check scripted greetings against older saves with pending dialogue packages, set `REGIS_RETURN` to the NCR autosave just outside the Great Khan Longhouse after taking Karl’s journal. Its sibling `autosave.json.bak` must be the preceding interior save. Set `VICTOR_RETURN` to the House autosave on returning to the Lucky 38 casino after the Fort. The tests read these saves without writing them. They check four exterior streaming crossings and a save restore for Regis, then a fresh activation and the elevator menu for Victor.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" \
  OPENBRYO_REGIS_SAVE="$REGIS_RETURN" OPENBRYO_VICTOR_SAVE="$VICTOR_RETURN" \
  cargo test --locked --release -p openbryo-app --test scripted_greetings \
  -- --ignored --nocapture --test-threads=1
```

To replay the school fight, set `KINGS_BEFORE` to the VMS29 objective 70 arrival save and `KINGS_AFTER` to the historical save where the singer killed the King and the NCR captain killed Pacer. The check uses the latter as a read-only record of the faction changes. It starts the encounter from the former, takes the offered Hsu reply and follows the five-line argument. It checks the resulting targets and hits in both data sets with the player standing still.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" \
  OPENBRYO_KINGS_BEFORE="$KINGS_BEFORE" OPENBRYO_KINGS_AFTER="$KINGS_AFTER" \
  cargo test --locked --release -p openbryo-app --test faction_assist \
  -- --ignored --nocapture --test-threads=1
```

To check `GetInCell` against the original Hoover Dam timer, set `TRANSLATED_MASTER` to the translated `FalloutNV.esm`. The component runs Moore’s and Grant’s dialogue results and the original quest scripts, then checks the visitor center, the exterior door landing and a departure to the embassy. It also checks the Fort and ordinary overlapping cell names. Optionally supply `OPENBRYO_POWER_PLANT_SAVE` for an offices save with its power plant `.bak` and `OPENBRYO_EMBASSY_SAVE` for the embassy. The test reads these saves without modifying them.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" OPENBRYO_LOCALIZED_ESM="$TRANSLATED_MASTER" \
  cargo test --locked --release -p openbryo-app --test cell_membership \
  -- --ignored --nocapture --test-threads=1
```

To check `IsWaterObject`, run the original Freeside pump script and the plain Hoover Dam valve on both masters and a v35 pack. The test sets the pump's paid flag in memory, checks the script's ownership and payment effects, and samples the selected animation clips on the first-person hands and third-person body. A fresh pack includes optional `activation.bin`. With an older pack the test first checks that the condition stays unavailable, then loads a temporary companion without changing the pack. This check covers activation and animation. It does not measure healing, thirst or radiation.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" OPENBRYO_LOCALIZED_ESM="$TRANSLATED_MASTER" \
  cargo test --locked -p openbryo-app --test water_activation \
  -- --ignored --nocapture --test-threads=1
```

The patrol check compares source and installed actions, linked references and repeat flags, then waits through four stops and nine recorded lines in each format. The breathing check exercises the reward, equipment changes, two 75-second dives and removal of the effect. The streaming check compares triangle placement, collision buckets, terrain, actor references and geometry with full per-tile decoding.

The control room dialogue check reads two saves earned immediately after disconnecting the interface, while the character is still in the control room. Use the Legion save with the pending report and the Independent save with the chip, the prior meeting and the completed shutdown objective. It runs the offered conversations independently of travel, against both masters and the translated installation. Only continuous controller runs can certify the return journeys.

```sh
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_LOCALIZED_ESM="$TRANSLATED_MASTER" OPENBRYO_DATA="$RUNS/packed" \
  OPENBRYO_LEGION_REPORT_SAVE="$LEGION_CONTROL_SAVE" OPENBRYO_YESMAN_REPORT_SAVE="$YESMAN_CONTROL_SAVE" \
  cargo test --locked --release -p openbryo-app --test control_room_reports both_reports -- --ignored --nocapture
```

For the timed Ultra-Luxe exit, use a casino-floor save before the greeter takes the player’s weapons. Run `OPENBRYO_DATA="$DATA" OPENBRYO_ULTRA_LUXE_SAVE="$CASINO_SAVE" cargo test --locked -p openbryo-app --test delayed_portal -- --ignored --nocapture` on raw and packed data. The component checks the surrender script, locker return, original timer and a single native portal request. Verify the physical crossing and next autosave separately during the controller run.

For the next Legion assignment, use a save earned after reporting Pearl’s pledge and before talking to either Ultra-Luxe leader. Run `OPENBRYO_DATA="$DATA" OPENBRYO_WHITE_GLOVE_SAVE="$STRIP_SAVE" cargo test --locked -p openbryo-app --test control_room_reports white_glove -- --ignored --nocapture` on the raw game and again with the translated installation. This checks the refusal through both leaders, the return conversation, and the key from Caesar’s follow-up.

Use the Independent save from the first entry to Gomorrah with Side Bets objective 60 active, before the entrance guard greets the player. Run `OPENBRYO_DATA="$DATA" OPENBRYO_SIDE_BETS_SAVE="$GOMORRAH_ENTRY" cargo test --locked -p openbryo-app --test side_bets_contact -- --ignored --nocapture` against raw data and the translated installation. This isolates the greeting, save round trip and original quest script. Talking to the receptionist alone must leave 60 open. Talking to the guard must make the report available after the next quest update.

For the Independent meeting check, use an earlier penthouse save with no meeting objective and the casino arrival save after Yes Man accepted the meeting. The fixture checks the elevator, two actor greetings, the player walking into the basement trigger, all 15 recorded lines and the scripted return to the penthouse. Repeat with `OPENBRYO_DATA` pointing to the translated full pack. The controls, voices and timing are exercised within the component. The journey from New Game is verified separately.

```sh
OPENBRYO_DATA="$DATA" OPENBRYO_TOWER_PREVIOUS="$EARLIER_PENTHOUSE_SAVE" OPENBRYO_TOWER_SAVE="$CASINO_MEETING_SAVE" \
  cargo test --locked --release -p openbryo-app --test penthouse_meeting -- --ignored --nocapture
```

## Controller runs

```sh
python3 -B scripts/acceptance.py --binary "$BIN" --data "$DATA" \
  --group routes --route ch1 --seed 42 --out "$RUNS/raw-chapter"
python3 -B scripts/acceptance.py --binary "$BIN" --data "$RUNS/packed" \
  --group routes --render-replay --out "$RUNS/packed-routes"
```

`--route` can be repeated. Omitting it runs `ch1`, `goodsprings`, `powder`, `ncr`, `legion`, `house` and `yesman`. Each route starts at New Game. The driver observes the simulation and supplies controller input at a fixed step. Automated runs disable audio for reproducibility. `--render-replay` submits every replay frame and measures completed world swaps. Use separate audio checks and a real device for display and sound judgments.

Recordings contain axis and button samples, idle spans, state checks every 300 frames, and a final outcome. Replay uses a fresh process and profile. The runner validates the mode, data identity through the engine, input fingerprint, frame counts, chapter milestones, target references, objectives and final state. It also verifies the checksum of each autosave generation and compares both snapshots across the two processes, excluding the wall-clock save time and its checksum. Frame hashes compare repeats of one data set. Different locales and pack generations can follow different timings.

| Evidence | What to check |
| --- | --- |
| Chapter | Character creation and assessment, clinic exit, three distinct targets, an actual escort, all eight quest geckos across the three wells, player participation and the completed tutorial. No void recovery, death, frozen controls or prolonged black screen. |
| Town | Each path requires its own objectives and active battle. On the defense path verify all five recruitment results, settlers receiving explosives, the subsequent player reward and the final attack. |
| Factions | Observe active objectives before quest completion, then the route's battle objectives, matching story state, faction narration, conclusion and final screen. |
| Failures | Inspect the route report, input tail, log and any failure capture. Preserve the original tape. Fix the earliest divergence and start again. |

Each quest completion includes an `objective_frame` observed while that quest was still live. Objectives can overlap across quests. Completion must follow the itinerary and battle observations begin only after its prerequisites. Both the recording and replay must independently confirm the same frames. For a Pip-Boy return the pilot must have approached the marker in this run, discovered it, selected an available destination with normal inputs and arrived with elapsed game time. The verifier rejects quickloads and unavailable destinations.

`--test-playthrough` and the historical stage fixtures invoke gameplay methods directly. Use them for isolated regression checks only. Their output cannot certify a route.

## Stability and performance

```sh
cargo test --locked --release -p openbryo-world --lib \
  save::persistence_tests::seeded_save_load_1000_disk_cycles -- --ignored --exact
python3 -B scripts/acceptance.py --binary "$BIN" --data "$RUNS/packed" \
  --group components --out "$RUNS/components"
OPENBRYO_DATA="$RUNS/packed" cargo test --locked --release -p openbryo-app \
  --test packed_audio -- --include-ignored --nocapture
OPENBRYO_SOURCE_DATA="$DATA" OPENBRYO_DATA="$RUNS/packed" cargo test \
  --locked --release -p openbryo-app --bin openbryo \
  unrecorded_responses_keep_their_original_sound_fallbacks -- --ignored --nocapture
python3 -B scripts/acceptance.py --binary "$BIN" --data "$RUNS/packed" \
  --group frames --tier handheld --frames 3600 --out "$RUNS/frames-handheld"
python3 -B scripts/acceptance.py --binary "$BIN" --data "$RUNS/packed" \
  --group frames --tier desktop --frames 3600 --out "$RUNS/frames-desktop"
```

- The full audio test expects a pack with speech, effects and lip tracks. It decodes each archived clip, checks voice keys against the dialogue database and reads every associated lip track. Review the reported unrecorded responses and voices without lip data separately. This test does not exercise speaker output.
- `unrecorded_responses_keep_their_original_sound_fallbacks` compares every source and packed response pair that is absent from the voice pack through the runtime resolver. Existing stereo radio paths retain priority, and a missing stereo path can use only its named `_mono` companion under `Sound/songs`. Unavailable source sounds remain reported as unavailable. These SOUN fallbacks produce effects without a lip track.
- A gameplay autosave captures the current frame and writes it in the background. A second autosave, save access, return to the menu or normal shutdown waits for that write. The game confirms the save after the commit. An abrupt power loss can leave the previous generation as the latest valid save.
- The disk test compares a continuously running control with repeated save and reload, load-order remapping and ten truncated primary generations. Verify v14 migration, v15 recovery, profile isolation and the newest usable slot on removable storage too.
- The full-world check validates compressed cells and every new seek entry against the global placement directory. The index batch and the slowest sampled exact actor read must each finish in under 50 ms. Check large cells explicitly. The streaming budget accounts for a subset of memory. Record process peak RSS separately.
- Frame runs discard 60 warm-up intervals. Record resolution, tier, host, frame count, p50, p95, p99, maximum and frames over 50 ms. The longest measured interval is identified by `max_sample` and, during replay, `max_input_frame`. Record its `max_before_draw_ms` (including input, loading and simulation), `max_draw_ms` and `max_swap_ms` together. Within the pre-draw interval, `max_driver_ms`, `max_door_ms` and `max_stream_ms` cover controller checks, door loading including loading art, and exterior streaming respectively. The remainder includes the world simulation. These are wall times measured on the host thread. The hidden desktop window measures local submission throughput. A handheld graphics profile alone provides no physical-device FPS measurement.
- `summary.json` records only the selected checks. A successful subset leaves every unrun gate open. Keep raw and packed runs separate and investigate failures even if the process returned success.

## Before a stable release

- [ ] Use the same tested commit for runtime CI, the local build and all route replays. Keep the launcher and shared runtime installable on the same channel.
- [ ] Verify the signed-in user's actual device, TF1 and TF2 discovery, read-only assets, independent saves, cold boot, suspend, resume and rollback. Verify trust before remote access.
- [ ] Complete an extended session on each target device. Record loading spikes, memory growth, audio continuity, crashes and successful save recovery after restarts.
- [ ] Have a player check movement, collisions, companion behavior, dialogue pacing, V.A.T.S., visual transitions and ending continuity with sound enabled.
- [ ] Document exactly which source assets, language versions and optional content were exercised. Resolve failures and obtain human sign-off before publishing.
