# Feature: daemon-service (close Easy-Switch)
Objective: run `boltline daemon` automatically on both hosts so one Easy-Switch press moves both devices, in both directions. Branch: `feat/daemon-service`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace` (no code change expected) plus `systemd-analyze --user verify`.

## Specs
- S1: User request: "vamos a cerrar Easy-Switch como me recomiendas". Accepted recommendation: (1) "Arranque automático: un servicio de usuario de systemd que lance `boltline daemon` al iniciar sesión"; (2) "Instalarlo también en el PC2. Así la vuelta también se sincroniza: pulsas Easy-Switch 1 en un solo dispositivo y el otro lo sigue."
- S2: Safety, verbatim from CLAUDE.md: "Antes de ejecutar cualquier comando que cambie de canal, desempareje dispositivos o escriba configuración, pídeme confirmación y dime a qué equipo pasará el control y cómo volver al estado anterior." Enabling the service writes user configuration and makes key presses switch the other device: confirm before enabling on each host.
- S4: User: "la idea es que cualquiera pueda usarlo. Entonces, podemos sacar desde hya .deb o algo para que puedan instalarlo los demas, como pc2" then "si, vamos con el .deb". Accepted proposal: `.deb` built with cargo-deb containing `/usr/bin/boltline`, the udev rule in `/usr/lib/udev/rules.d/` (rules reloaded on install) and the user unit in `/usr/lib/systemd/user/`; the service is not enabled automatically; amd64 only; a GitHub Actions workflow builds the `.deb` and attaches it to a Release on `v*` tags (publishing stays the user's decision).
- S3: Remote work on PC2 needs explicit authorization of destination, operation and credentials; otherwise the user installs it there following `systemd/README.md`.

## Tasks
- [x] T1 (S1) systemd user unit + install docs — inline — commit (see log)
- [x] T2 (S1, S2) install and enable on PC1 after confirmation — inline — no repo change
- [x] T5 (S4) `.deb` packaging (cargo-deb metadata, maintainer scripts, unit uses system path) + CI job building it — inline — commit a289ebc
- [x] T6 (S4) release workflow on `v*` tags (draft GitHub Release with the `.deb`) — inline — commit (release), untested until a tag is pushed
- [ ] T3 (S1, S3, S4) install the `.deb` and enable the service on PC2 — inline
- [ ] T4 (S1) end-to-end test: Easy-Switch 2 on one device from PC1, Easy-Switch 1 on one device from PC2 — inline

## Log
- L1 (2026-12-02): "vamos a cerrar Easy-Switch como me recomiendas".
- L2 (2026-12-02): T1 files written: systemd/boltline-daemon.service (Type=exec, ExecStart=%h/.cargo/bin/boltline daemon, Restart=on-failure, RestartSec=10, WantedBy=default.target), systemd/README.md. `systemd-analyze --user verify`: only complaint is the binary not installed yet.
- L3 (2026-12-02): User: "si, instálalo y actívalo en el PC1". cargo install --locked to ~/.cargo/bin/boltline, unit copied to ~/.config/systemd/user, enabled --now. is-active: active; journal: "Watching /dev/hidraw3 (MX Keys S, MX Master 3S For Mac)".
- L4 (2026-12-02): Scope change, user: "si, vamos con el .deb". Added S4, T5, T6; T3 now installs the `.deb` on PC2. Delivery item (high-risk item 5: packaging, CI, release).
- L5 (2026-12-02): T5 done. cargo-deb 3.8.0 builds target/debian/boltline_0.1.0-1_amd64.deb: /usr/bin/boltline, /usr/lib/udev/rules.d/70-boltline.rules, /usr/lib/systemd/user/boltline-daemon.service, doc NOTICE/copyright/README.systemd.md; Depends libc6 (>= 2.38), libudev1. postinst reloads udev rules and triggers hidraw on configure; postrm reloads on remove (sh -n ok). Unit ExecStart is now the bare name `boltline daemon` (systemd resolves /usr/local/bin, /usr/bin). Added root README.md and CI job `deb` that builds and checks contents. Tests 53 passed, clippy/fmt clean. Note: PC1 still runs its earlier copy of the unit from ~/.config (with ~/.cargo/bin path). Risk: item 5 (packaging, CI).
- L6 (2026-12-02): T6 written: .github/workflows/release.yml on `v*` tags: checks tag == v<crate version>, runs tests, builds the .deb, `gh release create --draft --generate-notes` with the .deb attached (permissions: contents: write). YAML parses; not run yet (needs a tag push, user decision). Risk: item 5 (release).
- L7 (2026-12-02): Native review (lenses risk, resilience) on a289ebc..31c248b, consent "Revisar este cambio": approved and acknowledged. Advisory, non-blocking findings: R1 release.yml uses actions pinned to mutable refs with a contents:write token (pin SHAs); R4 gh release create not idempotent on rerun; R4 upgrade leaves the running user daemon on the old binary (document restart); R4 restart loop every 10 s without receiver floods the journal.
- L8 (2026-12-02): User: "si, corrige los 4 avisos". release.yml split into build (contents: read) and publish (contents: write, only GitHub artifact action + gh); all actions pinned to commit SHAs; publish reuses an existing draft (gh release upload --clobber) so reruns work. Unit: RestartSteps=6, RestartMaxDelaySec=600 (10 s growing to 10 min). README + systemd/README document restarting the service after an upgrade. systemd-analyze verify: no unknown keys; YAML parses; actionlint clean; .deb rebuilt with the new unit.
- L9 (2026-12-02): Native review of c1ed0a7 (risk, resilience), consent "Revisar este cambio": approved and acknowledged. Advisory: R1/R4 rerun after the draft is published would --clobber the published .deb (check isDraft); R4 backoff can delay sync up to 10 min after replugging (document restart; RestartSteps needs systemd >= 254).
- L10 (2026-12-02): User: "arregla el aviso y luego haz push con la PR". publish step now reads isDraft and fails instead of clobbering a published release. actionlint clean.
- L11 (2026-12-02): Native review of 87b3fbd approved and acknowledged. Advisory (pre-existing, fail-closed): gh release view treats any error as "absent". Pushed and opened PR.
