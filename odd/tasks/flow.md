# Feature: flow
Objective: a Logi Flow alternative: when the cursor reaches the screen edge facing the other computer, keyboard and mouse move there through Change Host and the cursor continues on the other screen; later, a shared clipboard. Branch: `feat/flow`.
Delivery: ask-on-risk. Test runner: `cargo test --workspace`.

## Specs
- S1: CLAUDE.md long-term priority: "una alternativa a Logi Flow". "Multiplataforma: la librería y la CLI deben compilar y funcionar en Linux y en Windows. Lo específico de cada sistema (hidraw, reglas udev, APIs de Windows) va aislado detrás de módulos con `cfg`. Motivo: en el futuro, Flow funcionará con nuestra propia herramienta en ambos sistemas, sin depender del protocolo propietario de Options+."
- S2: CLAUDE.md: "Ubuntu 26.04 usa Wayland por defecto: tenlo en cuenta en cualquier funcionalidad que dependa de la sesión gráfica, y comprueba el tipo de sesión en lugar de asumirlo." Observed: PC1 is X11 + Qtile 0.37.1; user: "te recuerdo que este PC1 tiene X11 y el PC2 tiene wayland. Ahora mismo ambos los tengo encendidos". PC1 will move to Qtile on Wayland later ("Cuando se termine este PC usara esa misma update").
- S3: Agreed approach (user: "si, vamos asi"), proposal verbatim: "Apoyarnos en el propio Qtile ... el mismo código funcionaría hoy en este PC (X11) y mañana en ambos (Wayland), sin depender de GNOME." Parts: "1. Pieza de Qtile: posición del cursor, geometría de pantallas, mover el cursor (aislada tras una interfaz, para añadir otros escritorios o Windows después). 2. Red entre los dos daemons: descubrirse, emparejarse de forma segura, y avisarse de las entradas por el borde. ... el daemon solo pasaría el teclado y ratón al otro PC si este responde por la red, así que nunca cambiaría a un PC apagado. 3. Cambio al llegar al borde: Change Host del teclado y ratón + el otro daemon coloca el cursor. 4. Portapapeles compartido, al final."
- S4: Safety, verbatim from CLAUDE.md: "Antes de ejecutar cualquier comando que cambie de canal, desempareje dispositivos o escriba configuración, pídeme confirmación y dime a qué equipo pasará el control y cómo volver al estado anterior." / "Nunca cambies a un canal que no tenga un host emparejado."
- S5: "Documenta en `docs/protocolo.md` lo que aprendas del protocolo (mensajes, funciones, respuestas reales de mis dispositivos)."
- Assumption: the network protocol between daemons is our own (no Logitech protocol); its design (transport, discovery, pairing/authentication) is proposed to the user before implementation.

## Tasks
- [ ] T1 (S1, S3) network design proposal: transport, discovery, pairing and authentication, message set; user decision before code — inline (research may be delegated: external crates/docs)
- [ ] T2 (S1, S2, S3) pointer backend trait + Qtile backend over its JSON IPC socket (position, screen geometry, warp); `cfg(unix)`; read-only test on PC1 (X11) then PC2 (Wayland) — inline
- [ ] T3 (S3) daemon-to-daemon link per T1 (discovery, pairing, liveness, messages) with unit tests — inline
- [ ] T4 (S3, S4) edge switching: edge detection, peer liveness check, Change Host through the existing safety plan, peer places the cursor; real test after confirmation — inline
- [ ] T5 (S3) shared clipboard — inline, after T4

## Log
- L1 (2026-12-03): User: "si, adelante con la v0.2.0" then "en el PC2 sale 0.2.0 y active, adelante con Flow". Session check: PC1 Xorg + qtile (not GNOME Wayland). User: "En el otro pc estoy temrinando de migrar a Qtile con Wayland GDM. Cuando se termine este PC usara esa misma update. Que me recomiendas?" Recommendation accepted: "si, vamos asi. Ademas te recuerdo que este PC1 tiene X11 y el PC2 tiene wayland. Ahora mismo ambos los tengo encendidos".
- L2 (2026-12-03): Qtile 0.37.1 facts: `get_mouse_position()` and `warp_pointer(x, y)` exist in both backends (libqtile/backend/x11/core.py, backend/wayland/core.py); IPC socket `$XDG_CACHE_HOME/qtile/qtilesocket.<display>` accepts JSON (libqtile/ipc.py); root command `eval` exists. Branch feat/flow from main (v0.2.0). Remote work on PC2 needs explicit authorization of destination, operation and credentials.
