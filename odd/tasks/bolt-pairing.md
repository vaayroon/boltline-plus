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
- [ ] T1 (S4, S5) protocol research (clean-room notes) and design proposal — delegated research (mapping trigger: external sources)
- [ ] T2 (S1, S5) read-only receiver info needed for pairing (free slots, unique ID, notification flags) — inline
- [ ] T3 (S1, S2, S3) discovery + pairing in `hidpp` with unit tests from documented layouts; `boltline pair`; real test after confirmation — inline
- [ ] T4 (S1, S2) unpair in `hidpp`; `boltline unpair`; real test after confirmation — inline

## Log
- L1 (2026-12-03): User: "adelante con la nueva feature", accepting the proposal to start Bolt pairing with the read-only receiver side and design, and a confirmed real test on the free channel 3.
- L2 (2026-12-03): Branch created from main 7614083 + v0.1.1 merge. T1 research delegated to a read-only worker (Solaar/logiops for protocol facts only, no code).
