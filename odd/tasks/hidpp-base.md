# Feature: hidpp-base (phases 1 and 2)
Objective: HID++ base library + `boltline` CLI (list, features, switch). Branch: `feat/hidpp-base`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace`.

## Specs
- S1: Cargo workspace with at least two crates: protocol library (`hidpp`) reusable by a future daemon/GUI, and the CLI. Rust stable. "La librería y la CLI deben compilar y funcionar en Linux y en Windows. Lo específico de cada sistema (hidraw, reglas udev, APIs de Windows) va aislado detrás de módulos con `cfg`."
- S2: "Tests unitarios para la codificación/decodificación de mensajes HID++, sin necesidad de hardware. CI que compile en Linux y Windows."
- S3: "Comunicación HID con el crate `hidapi` (backend hidraw en Linux)". "En Linux, proporciona una regla udev para acceder sin root."
- S4: "detectar receptores Bolt y dispositivos conectados (por Bolt y por Bluetooth), leer nombre, batería, canal actual y la lista de funciones HID++ 2.0 que soporta cada dispositivo." "Descubre las funciones de cada dispositivo con la función raíz y el feature set de HID++ 2.0; no asumas índices de funciones fijos."
- S5: "`<nombre> list` → receptores, dispositivos, batería, canal actual"; "`<nombre> features <dispositivo>` → funciones HID++ soportadas". Binary name: `boltline`.
- S6: "`<nombre> switch <canal>` → cambia ambos dispositivos de canal" via HID++ "Change Host". "Nunca cambies a un canal que no tenga un host emparejado."
- S7: "Manejo de errores claro (thiserror/anyhow) y logging (tracing)."
- S8: "Documenta en `docs/protocolo.md` lo que aprendas del protocolo (mensajes, funciones, respuestas reales de mis dispositivos)."

## Tasks
- [x] T1 (S1, S2, S7) workspace, CI, HID++ message codec + unit tests — inline — commit ed93ca0
- [x] T2 (S3, S4, S8) hidapi transport, udev rule, receiver/device discovery (HID++ 1.0) — inline — commit 763bea3
- [x] T3 (S4, S5, S8) HID++ 2.0 root/feature set, name, battery, current host; `list`, `features` — inline — commit 8120a70
- [x] T4 (S6, S8) `switch` with paired-host check (HostsInfo 0x1815); user confirmation before real test — inline — commits bc55d74, 1740d58

## Log
- L1 (2026-12-01): "Lee el CLAUDE.md y empezamos con el desarrollo de este proyecto como me digas." Requirements: CLAUDE.md phases 1-2.
- L2 (2026-12-01): System exploration: Bolt receiver 046d:c548, HID++ interface = interface 2 (hidraw3), kernel driver hid-generic (no logitech-dj split; address devices by index), session X11/qtile (not Wayland). Plan approved. Logitune purged by user ("logitune eliminado purgeado y apruebo el plan").
- L3 (2026-12-01): T1 done. `cargo test --workspace`: 13 passed; `cargo clippy --workspace --all-targets -D warnings`: clean; `cargo fmt --check`: clean. RED not observed separately (tests and codec written in the same step). Windows CI not run yet (needs push). Next: T2 transport + udev rule + discovery.
- L4 (2026-12-01): T2 done (763bea3). Real hardware: `boltline list` shows Bolt receiver /dev/hidraw3 (2 connected), slot 1 MX KEYS S (B378, HID++ 4.5), slot 3 MX Master 3S (B034, HID++ 4.5). Tests 26 passed, clippy clean. Findings in docs/protocolo.md (0xB5 layouts, ping replies, hidapi duplicate path, asleep device retry). udev rule udev/70-boltline.rules not installed yet (user sudo). Windows build unverified locally (no mingw); pending CI.
- L5 (2026-12-01): T3 done (8120a70). Real output: MX Keys S 100% channel 1/3 (34 features); MX Master 3S For Mac 95% channel 1/3 (36 features). Change Host is v2 on keyboard, v1 on mouse. Tests 32 passed, clippy clean. Next: T4 switch; first read HostsInfo 0x1815 (read-only) to decide paired-channel check.
- L6 (2026-12-01): T4 code done (bc55d74). HostsInfo real: channels 1 and 2 paired, 3 empty, on both devices. Dry runs: switch 1 -> already there; switch 2 -> plan both 1->2; switch 3 -> refused NotPaired; switch 4 -> refused NoSuchChannel; answering "no" cancels. Tests 41 passed, clippy clean. Pending: real `switch 2` test (needs user confirmation per CLAUDE.md), Windows CI.
- L7 (2026-12-01): First real `switch 2 --yes`: commands sent without error, but 3 s later both devices were online on channel 1 of receiver A. User then reported: "De momento solo tengo un bolt conectado a este pc. el otro o esta conectado a otro pc ni el el otro pc esta encendido." So channel 2 is paired (receiver B) but host B was not reachable. Result inconclusive: firmware fallback to channel 1 vs command ignored. Lesson: "paired" (HostsInfo) does not mean "host reachable"; HID++ from host A cannot check host B. Retest with B powered and receiver B connected.
- L8 (2026-12-01): Second real `switch 2 --yes` with Ubuntu 2 up and receiver B connected ("ubuntu 2 levantado y receptor B conectado"): both devices offline on receiver A at 2 s, 5 s, 10 s. Register 0x02 still reported 2, so it is not a live count; `list` now shows online/total from pings. Pending: user confirmation that input works on Ubuntu 2 and that Easy-Switch 1 brings it back.
- L9 (2026-12-01): User: "si, funcionaron en el ubuntu 2 y ya he vuelto." Physical Easy-Switch 1 on both devices brought them back; `list` shows 2/2 online, channel 1/3. T4 verified end to end. Feature complete locally. Pending: push + Windows CI, udev rule install, license. Idea for daemon phase: when one device leaves this host, switch the other one too (needs investigation of receiver disconnect notifications).
- L10 (2026-12-01): License decision. User: "que puedan usarla pero mencionandonos". Chosen Apache-2.0 (attribution via retained copyright + NOTICE propagation, plus patent grant). Added LICENSE (canonical text), NOTICE, `license = "Apache-2.0"` in workspace.
- L11 (2026-12-01): Pushed origin/main (9bfbc1c) and feat/hidpp-base; draft PR #1 opened. CI run 46709858614: fmt pass, build ubuntu-latest pass (38 s), build windows-latest pass (1m7s) — clippy -D warnings + 41 tests on both. Windows runtime with real hardware still untested.
