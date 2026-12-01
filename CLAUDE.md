# Proyecto: alternativa a Logi Options+ para Linux, en Rust

## Contexto
Quiero crear una herramienta nativa para Linux que sustituya a Logi Options+.
Se llamara BoltLine+. La url del repo es https://github.com/vaayroon/boltline-plus.git.
Mis prioridades a largo plazo son: emparejamiento con receptores Bolt,
cambio de canal Easy-Switch por software y una alternativa a Logi Flow.

Hardware disponible:
- Teclado Logitech MX Keys S
- Ratón Logitech MX Master 3S
- 2 receptores Logi Bolt (uno por ordenador)

## Entornos de prueba
- Equipo A: Ubuntu 26.04 LTS (equipo principal de desarrollo)
- Equipo B: Windows 11 o Ubuntu 26.04 LTS, según la prueba

Configuración prevista: teclado y ratón emparejados con el equipo A en el
canal 1 (receptor Bolt A) y con el equipo B en el canal 2 (receptor Bolt B).
Así, cambiar de canal pasa el control al otro equipo en lugar de dejarme
sin entrada. Tengo acceso SSH entre equipos para recuperar el control.

Uso de cada combinación:
- Ubuntu + Ubuntu: desarrollo principal, Easy-Switch y, más adelante,
  Flow entre Linux.
- Ubuntu + Windows 11: Options+ instalado en Windows como referencia.
  Sirve para comparar comportamiento y para capturar tráfico HID con
  Wireshark + USBPcap cuando haga falta entender el protocolo.
  Al probar nuestra herramienta en Windows, Options+ debe estar cerrado
  para que no interfiera.

Ubuntu 26.04 usa Wayland por defecto: tenlo en cuenta en cualquier
funcionalidad que dependa de la sesión gráfica, y comprueba el tipo
de sesión en lugar de asumirlo.

## Objetivo de esta sesión (fases 1 y 2)
1. Base HID++ en Rust: detectar receptores Bolt y dispositivos conectados
   (por Bolt y por Bluetooth), leer nombre, batería, canal actual y la
   lista de funciones HID++ 2.0 que soporta cada dispositivo.
2. Easy-Switch por software: cambiar de canal (host) el teclado y el
   ratón a la vez, mediante la función HID++ "Change Host".

Entregable: una CLI funcional, por ejemplo:
- `<nombre> list` → receptores, dispositivos, batería, canal actual
- `<nombre> features <dispositivo>` → funciones HID++ soportadas
- `<nombre> switch <canal>` → cambia ambos dispositivos de canal

## Requisitos técnicos
- Rust estable. Workspace de Cargo con al menos dos crates:
  una librería del protocolo (`hidpp`) y la CLI. La librería debe ser
  reutilizable por un futuro daemon y por una interfaz gráfica.
- Multiplataforma: la librería y la CLI deben compilar y funcionar en
  Linux y en Windows. Lo específico de cada sistema (hidraw, reglas udev,
  APIs de Windows) va aislado detrás de módulos con `cfg`. Motivo: en el
  futuro, Flow funcionará con nuestra propia herramienta en ambos
  sistemas, sin depender del protocolo propietario de Options+.
- Comunicación HID con el crate `hidapi` (backend hidraw en Linux) salvo
  que haya una razón de peso para otra opción; justifícala.
- En Linux, proporciona una regla udev para acceder sin root.
- Descubre las funciones de cada dispositivo con la función raíz y
  el feature set de HID++ 2.0; no asumas índices de funciones fijos.
- Manejo de errores claro (thiserror/anyhow) y logging (tracing).
- Tests unitarios para la codificación/decodificación de mensajes HID++,
  sin necesidad de hardware. CI que compile en Linux y Windows.

## Referencias
- Solaar (Python) y logiops (C++) son las mejores referencias del
  protocolo HID++ y de los receptores Bolt. Úsalos para entender el
  protocolo, pero escribe una implementación propia. Ojo: Solaar es
  GPL; si copiamos código o estructura de forma directa, el proyecto
  tendría que ser GPL. Avísame si algo nos acerca a eso.
- Options+ en Windows como referencia de comportamiento, no de código.

## Seguridad durante las pruebas (importante)
- Uso este mismo teclado y ratón para trabajar contigo.
- Antes de ejecutar cualquier comando que cambie de canal, desempareje
  dispositivos o escriba configuración, pídeme confirmación y dime
  a qué equipo pasará el control y cómo volver al estado anterior.
- Nunca cambies a un canal que no tenga un host emparejado.
- Las operaciones de solo lectura las puedes ejecutar libremente.

## Forma de trabajar
1. Primero, explora el sistema: lista los dispositivos hidraw,
   identifica los receptores Bolt, comprueba permisos y tipo de sesión.
2. Propón un plan y la estructura del proyecto antes de escribir código.
3. Avanza en pasos pequeños y verificables con el hardware real.
4. Documenta en `docs/protocolo.md` lo que aprendas del protocolo
   (mensajes, funciones, respuestas reales de mis dispositivos).

No implementes todavía: emparejamiento Bolt, Flow, portapapeles
compartido ni interfaz gráfica. Diseña la librería pensando en ellos.

## Ingeniería inversa con REA
- El servidor MCP de REA está disponible, con Ghidra como provider.
  SI no es asi, guiame para instalarlo correctamente.
- No lo uses en las fases 1 y 2: el protocolo HID++ está documentado
  por Solaar y logiops. Úsalo solo cuando falte información, y
  pregúntame antes de empezar un análisis.
- Objetivo: los binarios de Options+ copiados en ~/re-targets/optionsplus
  (fuera del repo). Solo análisis estático: no ejecutes ni modifiques
  los binarios.
- Enfoque clean-room: documenta el comportamiento observado (mensajes
  HID++, formatos de red, secuencias) en docs/protocolo.md, pero nunca
  copies código descompilado al proyecto. La implementación se escribe
  a partir de esa documentación.
- Nunca subas al repo binarios, salidas descompiladas ni capturas de
  Options+. Añade las rutas correspondientes a .gitignore.
