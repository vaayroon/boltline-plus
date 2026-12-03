# Feature: bolt-pairing
Objective: pair and unpair devices with a Logi Bolt receiver from `boltline`, without Logi Options+. Branch: `feat/bolt-pairing`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace`.

## Specs
- S1: CLAUDE.md long-term priority: "emparejamiento con receptores Bolt". Library first (`hidpp`), reusable by the daemon and a future GUI; Linux and Windows build.
- S2: Safety, verbatim from CLAUDE.md: "Antes de ejecutar cualquier comando que cambie de canal, desempareje dispositivos o escriba configuración, pídeme confirmación y dime a qué equipo pasará el control y cómo volver al estado anterior." Applies to every real pairing, unpairing or discovery test.
- S3: Agreed approach (proposal accepted with "adelante con la nueva feature"): "Empezaría por la parte de solo lectura del receptor y el diseño, y la prueba real de emparejamiento iría con tu confirmación, usando el canal 3 libre."
- S4: Clean-room, verbatim from CLAUDE.md: "Úsalos para entender el protocolo, pero escribe una implementación propia. Ojo: Solaar es GPL; si copiamos código o estructura de forma directa, el proyecto tendría que ser GPL. Avísame si algo nos acerca a eso." Protocol facts go to `docs/protocolo.md` first; code is written from that document.
- S5: "Documenta en `docs/protocolo.md` lo que aprendas del protocolo (mensajes, funciones, respuestas reales de mis dispositivos)."
- Assumption: CLI shape to be proposed after the protocol research (e.g. `boltline pair`, `boltline unpair <device>`).

## Tasks
- [x] T1 (S4, S5) protocol research (clean-room notes) and design proposal — delegated research (mapping trigger: external sources) — commit f787c33
- [x] T2 (S1, S5) read-only receiver info needed for pairing — no code needed: flags register 0x00 already reads `00 01 00` (wireless on); slots come from existing 0xB5 reads
- [x] T3 (S1, S2, S3) discovery + pairing in `hidpp` with unit tests from documented layouts; `boltline pair`; real test after confirmation — inline — commits 392c40d, 8d1b8d1, f092846, 04919ce (docs)
- [ ] T4 (S1, S2) unpair in `hidpp`; `boltline unpair`; real test after confirmation — inline

## Log
- L1 (2026-12-03): User: "adelante con la nueva feature", accepting the proposal to start Bolt pairing with the read-only receiver side and design, and a confirmed real test on the free channel 3.
- L2 (2026-12-03): Branch created from main 7614083 + v0.1.1 merge. T1 research delegated to a read-only worker (Solaar/logiops for protocol facts only, no code).
- L3 (2026-12-03): T1 research returned (Solaar e7304c4, logiops d3a6685, facts only); notes written in own words to docs/protocolo.md (f787c33); downloaded sources deleted. Key risk: pairing is believed to replace the host on the device's currently selected channel. Design: `hidpp::pairing` (pure parsers for 0x53/0x4F/0x4D/0x4E/0x54 + request builders for 0xC0/0xC1, a session that collects one discovered device), `boltline pair` (discover, show devices, confirm before the pair write, show passkey instructions, wait for result, cancel on exit), `boltline unpair <device>` (confirmation). First hardware step: discovery only, cancelled before the pair write.
- L4 (2026-12-03): T3 library + CLI written. Parsers/builders: RED observed (6 of 7 tests failed on stubs), GREEN after implementation (one test expectation fixed: name chunks carry 13 padded bytes). Session (discovery + pair over Channel) and `boltline pair [--timeout]`: written with their tests; RED not observed separately. `cargo test --workspace` 66 passed, clippy/fmt clean. Pending: hardware discovery-only test (answer 'no'), then a real pairing after confirmation.
- L5 (2026-12-03): User: "vamos con la prueba". Discovery-only hardware test (mouse on free channel 3, `boltline pair --timeout 60` answered "no"): device found, cancel worked, nothing paired; mouse back on channel 1 (`boltline list`). Capture showed name chunks after the first carry no length byte; the name came out as "MX Master 3S \0". RED test from the real frames failed, fixed the parser, GREEN; `cargo test --workspace` 68 passed, clippy/fmt clean. Capture documented in docs/protocolo.md. Next: decide the real pairing test strategy.
- L6 (2026-12-03): User confirmed the real test ("si, adelante!") of pairing the mouse on its free channel 3 with receiver A; user ran `boltline pair` in their own terminal. Result: "Paired MX Master 3S M in receiver slot 2." `boltline list`: mouse now in slot 2 (channel 3, online) and slot 3 (channel 1, offline). Re-pairing adds a slot instead of replacing it. Capture documented. Pending: user returns the mouse to channel 1 to confirm slot 3 still works; T4 real test can then unpair slot 2 to restore the original state.
