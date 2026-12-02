# Feature: daemon-service (close Easy-Switch)
Objective: run `boltline daemon` automatically on both hosts so one Easy-Switch press moves both devices, in both directions. Branch: `feat/daemon-service`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace` (no code change expected) plus `systemd-analyze --user verify`.

## Specs
- S1: User request: "vamos a cerrar Easy-Switch como me recomiendas". Accepted recommendation: (1) "Arranque automático: un servicio de usuario de systemd que lance `boltline daemon` al iniciar sesión"; (2) "Instalarlo también en el PC2. Así la vuelta también se sincroniza: pulsas Easy-Switch 1 en un solo dispositivo y el otro lo sigue."
- S2: Safety, verbatim from CLAUDE.md: "Antes de ejecutar cualquier comando que cambie de canal, desempareje dispositivos o escriba configuración, pídeme confirmación y dime a qué equipo pasará el control y cómo volver al estado anterior." Enabling the service writes user configuration and makes key presses switch the other device: confirm before enabling on each host.
- S3: Remote work on PC2 needs explicit authorization of destination, operation and credentials; otherwise the user installs it there following `systemd/README.md`.

## Tasks
- [x] T1 (S1) systemd user unit + install docs — inline — commit (see log)
- [x] T2 (S1, S2) install and enable on PC1 after confirmation — inline — no repo change
- [ ] T3 (S1, S3) install and enable on PC2 (user or authorized SSH) — inline
- [ ] T4 (S1) end-to-end test: Easy-Switch 2 on one device from PC1, Easy-Switch 1 on one device from PC2 — inline

## Log
- L1 (2026-12-02): "vamos a cerrar Easy-Switch como me recomiendas".
- L2 (2026-12-02): T1 files written: systemd/boltline-daemon.service (Type=exec, ExecStart=%h/.cargo/bin/boltline daemon, Restart=on-failure, RestartSec=10, WantedBy=default.target), systemd/README.md. `systemd-analyze --user verify`: only complaint is the binary not installed yet.
- L3 (2026-12-02): User: "si, instálalo y actívalo en el PC1". cargo install --locked to ~/.cargo/bin/boltline, unit copied to ~/.config/systemd/user, enabled --now. is-active: active; journal: "Watching /dev/hidraw3 (MX Keys S, MX Master 3S For Mac)".
