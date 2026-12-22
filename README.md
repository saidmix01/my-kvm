# my-kvm

**Español** · [English](README.en.md)

Un KVM por software, minimalista: comparte el ratón y el teclado de un equipo con otro por la
red local. Al llevar el cursor al borde configurado del servidor, el control pasa al cliente;
al volver al borde de retorno, vuelve al servidor. También sincroniza el portapapeles (texto e
imágenes) y envía archivos arrastrándolos a la ventana.

Versión actual: **1.0.0** (ver [CHANGELOG.md](CHANGELOG.md)).

- Tema claro, interfaz en **español o inglés** (sigue el idioma del sistema; se puede cambiar).
- Descubrimiento automático de equipos y emparejamiento con **código de seis cifras**.
- Cifrado TLS 1.3 con certificado en ambos lados y huellas SHA-256.
- Vive en la **bandeja del sistema**: cerrar la ventana solo la oculta.
- Sin terminal en Windows y macOS; `.app` y `.dmg` para macOS.

> **Solo para redes locales de confianza.**

## Plataformas

| Plataforma | Captura y envío de entrada | Inyección en el cliente | Interfaz y bandeja |
|---|---|---|---|
| Windows | Sí | Sí | Sí |
| macOS | Sí (requiere permisos) | Sí (requiere permisos) | Sí |
| Linux | No implementado | No implementado | Ventana sí; bandeja no |

Windows y macOS están probados a mano (servidor en Windows, cliente en macOS). Linux solo
compila la interfaz: el modo servidor y el modo cliente terminan con un error explicativo.

## Compilación

Requisito común: [Rust](https://rustup.rs) (edición 2021 o posterior).

```bash
cargo build --release
cargo test
cargo clippy --all-targets
```

El ejecutable queda en `target/release/my-kvm` (`target\release\my-kvm.exe` en Windows).

### Windows

- Instala Rust con `rustup` y las **Build Tools de Visual Studio** (carga de trabajo
  «Desarrollo para el escritorio con C++»).
- El `.exe` de release se abre sin terminal y lleva el icono de la aplicación. Desde una terminal
  los mensajes se ven en ella; la compilación de depuración sí abre terminal.
- Para controlar ventanas de aplicaciones elevadas (como el Administrador de tareas) ejecuta
  `my-kvm` como administrador en ambos equipos: Windows bloquea la entrada simulada hacia procesos
  con más privilegios.

### macOS

```bash
xcode-select --install                    # una sola vez
./scripts/package-macos.sh                # para la arquitectura de este Mac
./scripts/package-macos.sh --universal    # Intel + Apple Silicon
```

Deja `dist/my-kvm.app` y `dist/my-kvm-<versión>.dmg`. La primera vez, abre con clic derecho →
**Abrir** (la firma es local) y concede a **my-kvm** los permisos en **Ajustes del Sistema →
Privacidad y seguridad**: **Accesibilidad** (inyectar eventos en el cliente) y **Monitorización de
entrada** (capturar en el servidor). Si recompilas, macOS puede pedir de nuevo Accesibilidad: quita
y vuelve a añadir my-kvm en esa lista.

### Linux (Debian / Ubuntu)

```bash
sudo apt install build-essential pkg-config cmake \
    libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev \
    libxrandr-dev libxi-dev libgl1-mesa-dev libasound2-dev
cargo build --release
```

## Uso

Ejecuta `my-kvm` sin argumentos (doble clic en Windows o macOS) o con `my-kvm --gui`.

### Emparejar dos equipos (primera vez)

1. En el equipo con el ratón físico elige **Servidor** y pulsa **Iniciar**. Se anuncia solo en
   la red.
2. En el otro equipo elige **Cliente**. **Equipos en la red** lista los servidores (pulsa
   **Escanear** para refrescar). Un clic rellena la dirección y la huella; doble clic conecta. Si
   no aparece, usa **+ Añadir IP manual**.
3. El cliente muestra un **código de seis cifras** y el servidor muestra una ventana con el mismo
   código. Comprueba que coinciden y pulsa **Aceptar**.
4. Desde ahora el servidor aparece como **Verificado** y el cliente en **Equipos emparejados**; no
   hace falta aprobar nada más. **Quitar** revoca un equipo.

Si los códigos no coinciden, pulsa **Rechazar**: alguien se interpone o se conecta un equipo
distinto del esperado.

### Cerrar, bandeja y salir

La «X» de la ventana **no cierra la aplicación**: la oculta en la bandeja del sistema y la
conexión sigue activa. Un clic en el icono de la bandeja la muestra; para salir de verdad usa
**Cerrar** en el menú del icono. (En Linux, sin bandeja, la «X» minimiza.)

### Ajustes (engranaje)

- **Idioma**: Automático (el del sistema), Español o English.
- Solo portapapeles, avisos al conectar y desconectar, iniciar con el sistema, iniciar minimizado
  en la bandeja y minimizar a bandeja.
- La versión aparece al final de la ventana de ajustes (`my-kvm --version` en la terminal).

### Archivos de la aplicación

Están en `%APPDATA%\my-kvm\` (Windows), `~/Library/Application Support/my-kvm/` (macOS) o
`~/.config/my-kvm/` (Linux).

| Archivo | Contenido |
|---|---|
| `gui.toml` | Última configuración de la interfaz (incluye `language = "auto" \| "es" \| "en"`). |
| `cert.pem`, `key.pem` | Identidad del servidor. |
| `client_cert.pem`, `client_key.pem` | Identidad de este equipo como cliente. |
| `trusted_clients.toml`, `trusted_servers.toml` | Equipos aceptados, por huella. |

### Cómo funciona el emparejamiento

- Cada equipo tiene un certificado propio; su huella SHA-256 es su identidad. La conexión usa
  TLS 1.3 con certificado en **ambos lados**.
- El servidor anuncia nombre, puerto y huella por UDP (`24801`). Ese anuncio **no está
  autenticado**, por eso la primera conexión exige el código, que cada equipo calcula con las dos
  huellas: si alguien se interpone, no coinciden.
- Una solicitud sin respuesta caduca a los 60 segundos. Si un equipo cambia de certificado, vuelve
  a pedir aprobación.
- Cortafuegos: el servidor necesita TCP `24800` y UDP `24801` de entrada (y TCP `24802` si comparte audio). Los anuncios son de
  difusión y normalmente no cruzan routers ni redes de invitados; ahí usa **+ Añadir IP manual**.

### Portapapeles y archivos

- **Texto** (hasta 1 MiB) e **imágenes** (PNG, hasta 8 MiB) se sincronizan solos.
- **Archivos y carpetas** no pasan por el portapapeles (otros programas, como los de escritorio
  remoto, dejan archivos temporales ahí). Con los dos equipos conectados, **arrástralos a la ventana**:
  el otro equipo los guarda en `Descargas/my-kvm` y avisa. Si el nombre existe, añade ` (1)`.
  Límites: 1000 archivos, 2 GiB, 16 niveles de carpetas.
- **Solo portapapeles**: mantiene la sincronización sin que el cursor cruce.

### Compartir audio

El audio se comparte por un **canal propio** (puerto TCP `24802`), separado del de ratón y teclado,
para que una copia de archivos o un corte de control nunca corten la música. Usa el mismo TLS y las
mismas huellas emparejadas.

- Cada equipo elige su papel: **Enviar audio desde este equipo** o **Recibir audio en este
  equipo** (Ajustes, o `--audio send|receive`). Un equipo envía y el otro recibe; el sentido lo
  decide cada uno, así que puede ser del servidor al cliente o al revés.
- Se captura lo que suena en el sistema. En **Windows** no hace falta nada más (captura por WASAPI
  en loopback). En **Linux** se usa el *monitor* de la salida predeterminada de PulseAudio o
  PipeWire. En **macOS** macOS no permite capturar la salida sin un driver: instala uno como
  [BlackHole](https://existential.audio/blackhole/), crea una salida múltiple que lo incluya y usa
  `--audio-device "BlackHole 2ch"` en el equipo que envía.
- Si en Linux no se encuentra el monitor, o el nombre indicado con `--audio-device` no existe, el
  error lista los dispositivos de entrada disponibles para elegir uno.
- El audio viaja en Opus a 128 kbit/s, estéreo a 48 kHz, con un búfer de 60 ms en recepción para
  absorber la variación de la red y ocultación de pérdidas. A esto se suma la latencia de la red y
  la del dispositivo de audio.
- El **servidor** es quien escucha en el puerto de audio, sea cual sea el sentido del audio: su
  cortafuegos debe permitir TCP `24802` de entrada.
- El canal de audio solo acepta equipos ya emparejados; con `--audio` en la línea de comandos, como
  el resto, acepta cualquiera.

### Atajos

- **Ctrl + Alt + Shift + Esc**: emergencia. Devuelve el control al servidor.
- **Ctrl + Alt + Shift + L**: bloquea la sesión de ambos equipos.

### Línea de comandos

```bash
# Servidor (el cliente está a su derecha)
my-kvm --mode server --bind 0.0.0.0:24800 --edge right
# Cliente (a la izquierda del servidor)
my-kvm --mode client --connect 192.168.1.10:24800 --edge left --fingerprint "AB:CD:EF:..."
```

El cliente reintenta cada 2 segundos. La línea de comandos **acepta a cualquier cliente** (no
tiene dónde mostrar la aprobación ni anuncia el servidor): para emparejar con código usa la
interfaz.

| Opción | Descripción |
|---|---|
| `--mode server\|client` | Rol del equipo. |
| `--bind IP:PUERTO` / `--connect IP:PUERTO` | Escucha del servidor / servidor al que conecta el cliente. |
| `--edge left\|right\|top\|bottom` | Borde que cede el control (servidor) o borde de retorno (cliente). |
| `--fingerprint AB:CD:…` | Huella del servidor que acepta el cliente. |
| `--cert` / `--key` | Certificado y clave del servidor (se generan si faltan). |
| `--insecure`, `--no-tls` | Solo pruebas y depuración. |
| `--clipboard-only` | Solo portapapeles. |
| `--audio off\|send\|receive` | Compartir audio: enviar lo que suena aquí, o reproducir lo que llega. |
| `--audio-port PUERTO` | Puerto TCP del canal de audio (por defecto 24802). |
| `--audio-device NOMBRE` | Dispositivo de entrada a capturar en macOS o Linux (p. ej. BlackHole o un monitor de PulseAudio). |
| `--config ARCHIVO` | TOML base (ver `config.example.toml`). |
| `--gui`, `--version` | Interfaz gráfica; versión. |

## Limitaciones conocidas

- Solo se usa el monitor principal.
- El cursor no reproduce la altura exacta a la que cruzó el borde.
- En macOS el signo del desplazamiento (scroll) no está verificado.
- Los envíos de archivos grandes comparten canal con el ratón y el teclado y pueden retrasarlos.
- Solo hay un cliente a la vez.
- Linux no tiene captura ni inyección de ratón y teclado; el audio compartido sí funciona.
- El audio usa TCP: en redes con mucha pérdida puede haber cortes breves. Un canal UDP con
  Opus sería el siguiente paso para redes inestables.
- El reloj del receptor y el del dispositivo de salida no están sincronizados: con horas de
  reproducción puede haber algún salto de muestra. No hay control adaptativo de deriva.
- Solo hay un flujo de audio a la vez; no se puede enviar en los dos sentidos simultáneamente.

## Licencia y créditos

my-kvm se distribuye bajo la **GNU General Public License v3.0 o posterior** (GPL-3.0-or-later);
el texto completo está en [LICENSE](LICENSE). Copyright (C) 2026 los autores de my-kvm.

El diseño se inspira en [lan-mouse](https://github.com/feschber/lan-mouse) (GPL-3.0).
