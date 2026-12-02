# Feature: easy-switch-sync (phase 3, first step)
Objective: `boltline daemon` makes the other devices follow when one device changes host with its Easy-Switch key. Branch: `feat/easy-switch-sync`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace`.

## Specs
- S1: Source question from the user: "Porque tengo que pulsar el easy-switch en el teclado y raton, con pulsarlo en uno no es suficiente?" Goal: pressing Easy-Switch on one device moves the others too. CLAUDE.md priority: "cambio de canal Easy-Switch por software".
- S2: Safety, verbatim from CLAUDE.md: "Nunca cambies a un canal que no tenga un host emparejado." The follower reuses `switch::plan`: if any device cannot confirm the target channel is paired, nothing is switched.
- S3: Safety, verbatim from CLAUDE.md: "Antes de ejecutar cualquier comando que cambie de canal, desempareje dispositivos o escriba configuración, pídeme confirmación y dime a qué equipo pasará el control y cómo volver al estado anterior." Applies to real daemon tests. The daemon has `--dry-run` (log only).
- S4: Detection uses the notifications captured on real hardware (docs/protocolo.md): Change Host event `11 <slot> <ChangeHost index> 00 00 <target>` (sw_id 0, target 0-based), sent before the device drops; HID++ 1.0 connection notification sub-ID 0x41 (bit 0x40 of the first parameter = link lost). Notifications must not be lost while the daemon sends requests.
- S5: Library first: the follow logic lives in `hidpp` (reusable by a future GUI); the CLI only prints events. Linux and Windows build (CI).
- Assumption: only devices behind the same receiver interface are synchronised in this step (the user's keyboard and mouse share receiver A).

## Tasks
- [x] T1 (S4) notification parsing + channel keeps unrelated messages for later reads; document capture — inline — commit 18a242e
- [x] T2 (S1, S2, S5) `sync::Follower`: tracks devices, reacts to Change Host events, plans and sends moves — inline — commit c36d521
- [x] T3 (S1, S3, S5) `boltline daemon [--dry-run]`, help/docs, remove temporary listen example; real test after confirmation — inline — commits 1bc0389 + docs commit

## Log
- L1 (2026-12-02): User accepted the proposal "arrancar formalmente la fase 3 en una rama nueva, con su documento de feature: el comando `boltline daemon`, que sigue los cambios de canal": "adelante".
- L2 (2026-12-02): Evidence (2026-12-01 capture, PC2 off, Easy-Switch 2 on MX Keys S): `11 01 0a 00 00 01` at .315, `10 01 41 10 41 78 b3` at .352 (link lost), link up 29 s later `10 01 41 10 01 78 b3`. Open question: the keyboard did not come back on its own after the physical key, while the software switch with PC2 off came back in about 3 s.
- L3 (2026-12-02): Branch created from main; cherry-picked the unpushed hidpp-base log commit (L11) as a2ed172.
- L4 (2026-12-02): T1 done. RED observed (2 parser tests failed on stubs; channel tests failed to compile), then GREEN: `cargo test -p hidpp` 47 passed; clippy -D warnings clean; fmt clean. Removed temporary crates/hidpp/examples/listen.rs. Risk: none (Channel::request now keeps unrelated messages in a 64-entry queue instead of dropping them; replies unchanged).
- L5 (2026-12-02): T2 done. RED: 4 of 6 sync tests failed on a stub follow(); GREEN after implementing it (one fixture fix: setCurrentHost is sent as a short report). `cargo test --workspace` 53 passed; clippy clean; fmt clean. Follower: resolves Change Host per online device at start and on link-up; on a Change Host event reads host info + Hosts Info of every other device, skips devices that do not answer (away), runs switch::plan, sends setCurrentHost unless dry-run. Added Device::with_features/into_features to keep feature caches. Risk: none (new module; Device additions are new methods).
- L6 (2026-12-02): T3 code done: `boltline daemon [--dry-run]` (one Follower per receiver with 2+ paired devices, polled round-robin every 100 ms; prints events). Help text checked. clippy/fmt clean, 53 tests pass. Differential check: `boltline list` output identical between base a2ed172 and this branch (both devices reported offline at that moment on both builds, so not a regression). Pending: dry-run test on hardware, then a real test after user confirmation (S3). Risk: none (new subcommand).
- L7 (2026-12-02): Hardware dry-run passed (PC2 on, both devices on channel 1 of receiver A). User pressed Easy-Switch 2 then 1 on the keyboard. Daemon output: "MX Keys S: Easy-Switch to channel 2" / "MX Master 3S For Mac: would follow, channel 1 -> 2" / "MX Keys S: disconnected" / "MX Keys S: connected". Mouse stayed (dry run). Pending: real test after confirmation.
- L8 (2026-12-02): Real test after confirmation ("si, adelante en modo real"), PC2 on. Daemon log shows two full cycles: "MX Keys S: Easy-Switch to channel 2" / "MX Master 3S For Mac: follows, channel 1 -> 2" / both disconnected / both connected. User: "ya volvi (yo creo que fue bien)". Afterwards `list`: 2/2 online, channel 1/3. The mouse sent no Change Host event of its own after the software switch (no echo). Daemon stopped manually. Feature complete locally.
