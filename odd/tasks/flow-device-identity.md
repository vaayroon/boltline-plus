# Flow device identity

Objective: Flow must move keyboard and mouse together after a reboot, with devices on different computers, off or asleep, and with concurrent HID++ readers.
Branch: `fix/flow-device-identity`. Delivery: `ask-on-risk`. Tests: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`.

## Specs

- S1. Replies from other readers must not be taken as ours. Evidence: `boltline list` on PC1 while the daemon ran printed `MX Master 3S ForMX M` (request `getDeviceName` offset `0x10` got the offset-0 reply). Every request gets its own software ID (rotating `1..=15`, seeded per process), so a reply to another reader does not match. A Hosts Info slot reply must name the slot asked for.
- S2. The list of known devices identifies a device by receiver interface and slot, not by name; each lookup refreshes its name. A name read once wrong must not leave a second entry that blocks the hand-over.
- S3. "puede ser que cuando se inicio todo tenia el teclado en un PC y el raton en otro PC o el raton apagado. No se bien. Pero habria que contemplar estos casos para que no pase lo que pasa ahora." Each computer remembers the last channel reported for each device (on both sides) instead of replacing the whole list, so a device on the other computer, off or asleep keeps its route. Decided by the user (L7): when a device has no route and several channels name the peer's receiver, the channel every reported route uses wins if it is one of them.
- S4. Route names are compared ignoring case at the edge, as the keyboard's Easy-Switch key already does.
- S5. Docs (`docs/flow.md`) describe S1-S4. README upgrade line gains `systemctl --user daemon-reload` (decided 2026-12-04, deferred to this feature).
- S7. Flow knows every paired device of this computer's receivers and takes their connection state from the Easy-Switch watcher (`connected` / `disconnected`). At the edge it reads only the devices connected now; devices away are skipped without waiting for a timeout. A device that just arrived is moved with the others.
- S8. Each computer keeps the routes it learned (its own and the peer's) in a state file, so a daemon restart or a reboot does not forget them.
- S9. Software IDs come from one counter for the whole process, so two channels reading at the same time do not share one.
- S6. Verified on hardware: the reboot case, keyboard and mouse on different computers at start, mouse off at start.

## Tasks

- [x] T1 (S1) rotating software ID, slot echo check. Route: inline. Risk: item 4 (concurrent readers), item 2 (switch safety guard).
- [x] T2 (S2) known devices keyed by address. Route: inline.
- [x] T3 (S3, S4) remembered routes, case-insensitive names. Tie-breaker: T3b pending decision. Route: inline.
- [x] T4 (S5) docs. Route: inline.
- [x] T3b (S3 assumption) tie-breaker. Route: inline. Risk: item 2 (switch safety).
- [x] T6 (S9) process-wide software ID counter. Route: inline. Risk: item 4. RED (compile, no `with_shared_sw_ids`), GREEN hidpp 102.
- [x] T7 (S7) connection state from the watcher; read only connected devices. Route: inline. Risk: item 4 (threads share state). RED (compile: no `Presence`, `connected`), GREEN workspace tests and clippy.
- [x] T8 (S8) routes kept in a state file. Route: inline. Risk: none (new file). RED (compile: no `Remembered`, `remember_peer`), GREEN workspace tests and clippy.
- [ ] T5 (S6, S7, S8) hardware test (user runs it).

## Log

- L1 (2026-12-09) User: "Copiar de PC1 a PC2 funciona y viceersa tambien. Ahora lo que falla es pasar del PC2 al 1. Falla tanto arrastrando el mouse como pulsando el E-S, el teclado pasa de PC2 a PC1 pero el raton se queda en el PC2." PC2 log: "Flow: not switching: several channels of X Master 3S For MX M may lead to the paired computer ([1, 3]); refusing to switch" and "Not following: cannot verify that channel 1 is paired on MX Master 3S For Mac; refusing to switch".
- L2 After `systemctl --user restart boltline-daemon.service` on PC2 the switch worked; `boltline list` printed `MX Master 3S ForMX M` on both PCs. Reproduced on PC1 (1 in 7 runs) with the debug trace above.
- L3 User: "puede ser que cuando se inicio todo tenia el teclado en un PC y el raton en otro PC o el raton apagado. ... habria que contemplar estos casos". Code check: `refresh_loop` replaces the reported routes, so a device away is forgotten; `address_key` includes the name, so a garbled name leaves a second entry.
- L4 User: "adelante, vamos con esta nueva feature/fix. Adelante!"
- Not explained yet: PC2 sync "cannot verify that channel 1 is paired" (no WARN, so possibly "device away"); recheck after T1.
- L5 T1: RED (compile: no `with_sw_id_seed`, `next_sw_id`, `UnexpectedReply`), GREEN 97/97 hidpp tests; workspace clippy and tests clean. Hardware check on PC1 pending: the mouse was offline during the run (receiver name `MX Master 3S M` shown).
- L6 T2-T4: RED observed for T3 (`plan_to_peer_matches_reported_names_ignoring_case` failed; `Local::merge` missing), GREEN workspace tests and clippy. T2 test written with the new key helper (no RED against the old key). The tie-breaker broke the existing test "Another device's report does not apply" (an earlier deliberate design), so it was taken out and asked to the user.
- L7 User chose "Usar el canal del teclado (Recommended)": a device without a route and several channels to the peer's receiver takes the channel every reported route uses, if it is one of them. This replaces the earlier rule "Another device's report does not apply".
- L8 T1 on PC1 hardware: new `boltline list` (rotating sw_id) 30 runs against the installed 0.3.0 daemon (fixed sw_id 0x0A, background lookup every 10 s): 0/30 garbled (before: about 1 in 7). Independent verifier launched over main..HEAD (risk items 2, 4).
- L9 Independent verifier (main..HEAD): no candidate-caused blocker; S1 PARTIAL (no echo check on `getHostDescriptor`), S2-S5 PASS; tests and clippy exit 0. One correction batch: descriptor echo check, same-name routes stay apart in `Local::merge`, `with_sw_id` clamps out-of-range values; the three probes added as tests. RED observed for the merge probe; the other two ran after the fix (cargo stopped at the failing crate first). Workspace tests and clippy green. Not changed (notes, safe direction): receivers lists only grow; stale route names stay and can make the tie-breaker refuse.
- L10 Native review (main..HEAD, lenses risk/resilience/reliability), consent granted by the user: approved and acknowledged, no blockers. Advisory, later work: address_key tested through slot_key only; Local::merge never prunes routes or receivers; sync tests use a fixed sw_id fixture.
- L11 (2026-12-09) T5 on hardware: every crossing from PC1 worked; PC2 failures: Flow moved only the mouse (19:15:11, keyboard missing from `known`); "several channels of MX Keys S may lead to the paired computer ([1, 3])" after PC1's daemon restart (routes only in memory); slow crossings (timeouts on devices away); `unexpected reply: asked for channel slot 0, got slot 77` (echo check worked; per-channel rotation can still collide). User: "Yo no veo que funcione del todo bien hay algunos momento que no cambia, otros que arrastro y tarda mucho en pasar de un pc a otro o no pasa."
- L12 User approved the plan (S7-S9): "adelante, sigue con el plan".
- L13 T6-T8 done (e6704ea, 128ca32, d4e0246). Independent verifier (f0a8626..HEAD): S8, S9 PASS; S7 PARTIAL with two candidate-caused blockers: B1 a device away took the receiver's shortened name (`MX Master 3S M`) in `known`, so after it came back its route was not found; B2 entries of a receiver that is gone (new hidraw path) stayed with presence `true`, so every crossing fell back to a full lookup. One correction batch: `update_known` (away devices added only if unknown; receivers missing from a lookup dropped). Probes `devices_away_keep_the_name_read_from_the_device` and `a_lookup_forgets_receivers_that_are_gone`: RED observed (both failed against the old merge), GREEN after the fix; workspace tests and clippy green. Non-blocking notes kept: without a running watcher (receiver with fewer than two devices) a returning device is skipped up to 10 s; a lookup ping timeout right after a connect can mark it away until the next refresh; entries in `flow-state.json` are never removed.
- L14 RDD assess (f0a8626..e1fd86c, committed-only): risk medium, review_due false (under_budget); no review started. Package rebuilt: target/debian/boltline_0.3.0-1_amd64.deb. Next: T5 hardware test.
- L15 (2026-12-09) T5 on hardware. User: "creo qeu todo bien salvo el ultimo punto 'raton apagado'. cuado arrastro para cambiar no cambia tarda varios segundos. Luego si ya funciona bien." PC2 log: service started 20:03:40, `Watching` 20:03:48, Flow connected 20:03:57; the crossing at 20:03:57 printed "not switching: the other computer is not connected", the next one at 20:03:59 worked. Cause: Flow's start waited for a full device lookup (ping timeouts on the mouse off and the keyboard on PC1), after the watcher's own discovery. Fix (S6, S8): Flow starts from the remembered routes and runs the first lookup at once in the background. No deterministic test (start-up needs config, network and HID); checked by workspace tests, clippy and the hardware rerun. Not changed: the Easy-Switch watcher still needs its own discovery (~8 s here) before following.
