# Snipping Tool en Rust

Reemplazo nativo de **Windows Snipping Tool** para **Windows 10 (build 19041+)** y **Windows 11**, escrito en Rust puro sobre Win32 + DXGI 1.5 + Direct2D/DirectWrite y diseñado específicamente para flujos rápidos con **agentes de IA** (chats web, IDEs y terminales PowerShell/WSL).

* Documento de arquitectura y diseño técnico: [docs/designs/snipping-tool-rust-design.md](./docs/designs/snipping-tool-rust-design.md)
* Ideación y análisis previo: [docs/designs/snipping-tool-rust.md](./docs/designs/snipping-tool-rust.md)

---

## Características principales

* **Captura rápida multi-monitor, DPI mixto y HDR→SDR:** Adquisición DXGI 1.5 (`DuplicateOutput1`) con tonemapping GPU zero-copy en Direct2D (`WhiteLevelAdjustment` → `HdrToneMap` → `ColorManagement`), conciencia `PerMonitorV2` y costura continua en espacio lógico DIP cuando un recorte cruza monitores con distinto escalado.
* **Cuatro modos de captura:**
  * **Área rectangular** (soporta múltiples monitores y DPI mixto).
  * **Ventana individual** (`DWMWA_EXTENDED_FRAME_BOUNDS` o `GetWindowRect` con toggle rápido en barra, mostrando `proceso.exe — Título` y excluyendo ventanas `DWMWA_CLOAKED`, shell y la propia app).
  * **Pantalla completa** (escritorio completo normalizado al DPI principal).
  * **Temporizador previo al congelado** (`3 s`, `5 s` o `10 s`, excluido de captura vía `WDA_EXCLUDEFROMCAPTURE` y cancelable con `Esc`).
* **Entrega inmediata para GUI y CLI:**
  * Copia atómica al portapapeles en formato `"PNG"` + `CF_DIBV5` sin robar foco (`WS_EX_NOACTIVATE`), ejecutada antes de la escritura en disco.
  * Guardado atómico en disco (`<archivo>.tmp` + `sync_all` + `rename`) dejando **solo PNGs finales** (`YYYYMMDD_HHMMSS_mmm.png`) en la carpeta configurada.
  * Presets de resolución de exportación para LLMs (`Original`, `2048 px`, `1568 px`, `1280 px`) directamente en el menú del tray.
  * Copia en 1 clic de la ruta del archivo formateada para **Windows** (`"C:\...\archivo.png"`) o **WSL** (`'/mnt/c/.../archivo.png'`).
  * Arrastrar y soltar saliente OLE (`CF_HDROP`) desde la miniatura de la tarjeta flotante, el historial o el botón **Arrastrar** del editor hacia navegadores/chats/terminales no elevadas.
* **Editor vectorial Direct2D + DirectWrite:**
  * Texto multilínea nativo Win32 `EDIT` efímero con soporte completo de IME, acentos, selección y portapapeles interno, re-editable con clic/doble clic/`Enter`, reposicionado automáticamente ante `WM_SIZE`/`WM_MOVE`/zoom/paneo y renderizado con `IDWriteTextLayout`.
  * Herramienta **Selección (`V`)** para mover, redimensionar con handles, recolorear, ajustar grosor, desplazar con flechas (`1 px` / `Shift+flecha` `10 px`) o borrar (`Del`/`Backspace`) cualquier anotación existente.
  * Flechas, rectángulos, elipses, líneas, trazo libre, resaltador translúcido, numeración secuencial automática (`1..N`), recorte no destructivo (`Crop` + botón `✕ Crop`), zoom manual (`Ctrl+rueda` / `Ctrl++/-/0`), paneo (`Espacio+drag` / botón medio) y pila `Undo/Redo` (hasta `100` pasos).
* **Privacidad y censura irreversible:**
  * Herramienta de censura (**Bloque sólido** o **Mosaico 16×16 px**, con selector directo en la barra del editor y en el tray) editable en RAM y quemada de forma irreversible en `base.png`, `thumb.png` y el PNG público al confirmar.
  * **Captura privada diferida** (`Ctrl+Alt+Shift+S`, tray o manteniendo `Shift` al confirmar la selección en el overlay): no escribe nada en disco ni portapapeles hasta confirmación explícita, y marca `CanIncludeInClipboardHistory = 0` y `CanUploadToCloudClipboard = 0` para no filtrar credenciales a `Win+V` ni Cloud Clipboard.
* **Historial local con tope configurable (50 por defecto):** Visor modeless (accesible desde el tray o con `Ctrl+Shift+H`) con carga perezosa virtualizada de thumbnails (`thumb.png`), copia rápida de imagen o ruta, arrastre `CF_HDROP`, re-edición de anotaciones no sensibles y reconciliación ante PNGs borrados o modificados externamente.
* **Integración reversible con Windows y bajo consumo en reposo:** Loop Win32 orientado a eventos (`GetMessageW`, 0 wakeups en `Idle`), workers dedicados `CaptureWorker` + `ExportWorker` (*latest-wins* con fallback WARP), evicción GPU por TTL + `EmptyWorkingSet`, inicio automático opcional (`HKCU\...\Run`), reemplazo reversible de `Print Screen` (`--restore-print-screen [--silent]`), instalador per-user Inno Setup, logs diarios rotativos con métricas de latencia y acción **Copiar diagnóstico** saneada.

---

## Requisitos y compilación

### Requisitos

* Windows 10 build `19041` (2004) o superior, o Windows 11 (`x86_64`).
* Toolchain Rust `stable-x86_64-pc-windows-msvc` (definido en [rust-toolchain.toml](./rust-toolchain.toml)) con `clippy` y `rustfmt`.
* Visual Studio Build Tools / Windows SDK (para enlazar Win32, DXGI, D3D11, Direct2D y DirectWrite).

### Compilar y ejecutar

```powershell
# Compilar binario final optimizado (sin consola en release)
cargo build --release --bin snipping-tool

# Ejecutar la aplicación residente en la bandeja del sistema
.\target\release\snipping-tool.exe

# Restaurar la tecla Print Screen de Windows si fue reasignada (agregar --silent en scripts)
.\target\release\snipping-tool.exe --restore-print-screen

# Generar instalador per-user (requiere Inno Setup `iscc` tras `cargo build --release`)
iscc .\installer\snipping-tool.iss

# Ejecutar la compuerta PoC de rendimiento/HDR/DPI (Fase 0)
cargo run --release --bin poc_gate
```

---

## Guía de uso

Al iniciar `snipping-tool.exe`, el proceso queda residente en la **bandeja del sistema** (área de notificación junto al reloj) con control de instancia única.

### 1. Atajos globales

| Atajo por defecto | Acción | Configurable en `config.toml` |
| :--- | :--- | :--- |
| `Ctrl+Shift+S` | Inicia captura rectangular (overlay congelado) | `custom_hotkey` |
| `Ctrl+Alt+Shift+S` | Inicia **captura privada diferida** | `private_capture_hotkey` |
| `Ctrl+Shift+H` | Abre o cierra el visor de **Historial de capturas** | `history_hotkey` |
| `Print Screen` | Opcional: reemplaza Snipping Tool de Windows (activar desde el tray) | `capture_print_screen` |
| `Esc` | Cancela un temporizador en curso o cierra el overlay activo | Fijo |

### 2. Menú de la bandeja del sistema (clic derecho en el ícono)

* **Capturar área (`Ctrl+Shift+S`):** Congela los monitores y abre el selector rectangular.
* **Capturar ventana:** Congela y permite elegir una ventana visible con un clic (`DWMWA_EXTENDED_FRAME_BOUNDS` o `GetWindowRect`).
* **Capturar pantalla completa:** Toma todo el escritorio e inmediatamente lo copia y guarda.
* **Captura privada (censurar antes de copiar) (`Ctrl+Alt+Shift+S`):** Congela la pantalla y abre el editor directamente sin escribir nada a disco ni portapapeles hasta confirmar.
* **Temporizador (`3 segundos` / `5 segundos` / `10 segundos`):** Muestra una píldora flotante no intrusiva antes de congelar la pantalla (útil para menús desplegables o tooltips; cancelable con `Esc`).
* **Historial de capturas... (`Ctrl+Shift+H`):** Abre o alterna la ventana del historial local.
* **Carpeta de capturas... / Abrir carpeta de capturas:** Elige la carpeta destino mediante el selector nativo de Windows o la abre en el Explorador.
* **Reemplazar tecla Print Screen:** Respalda `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`, desactiva el recorte nativo y registra `VK_SNAPSHOT`.
* **Iniciar con Windows:** Agrega o elimina la entrada en `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
* **Censura: Bloque sólido / Mosaico 16px:** Alterna el estilo predeterminado de censura.
* **Formato de ruta: Windows / WSL (/mnt/...):** Alterna cómo **Copiar ruta** formatea los paths para terminales PowerShell/CMD o WSL.
* **Resolución de exportación (LLM):** Elige rápidamente el tope de lado largo (`Original (100%)`, `2048 px`, `1568 px`, `1280 px`) guardado en `export.max_long_edge_px`.
* **Abrir config.toml:** Abre el archivo de configuración en el editor asociado.
* **Copiar diagnóstico:** Copia un reporte técnico saneado al portapapeles (incluyendo métricas de latencia `acquire/tonemap/stitch/encode/disk/clipboard`, sin píxeles ni nombres de usuario).
* **Salir:** Cierra ventanas activas, drena el `ExportWorker` si hay cambios estándar pendientes, libera GPU/hotkeys y finaliza.

### 3. Overlay de captura (pantalla congelada)

En la parte superior del monitor principal aparece una barra compacta:

* **Rectángulo** (o tecla `R`): Arrastra con el botón izquierdo para recortar un área.
* **Ventana** (o tecla `W`): Mueve el cursor sobre cualquier ventana visible para ver `proceso.exe — Título`, dimensiones y hacer clic izquierdo para capturarla.
* **Sin sombras / Con bordes** (visible en modo Ventana, o tecla `B`): Alterna entre `DWMWA_EXTENDED_FRAME_BOUNDS` (sin sombras ni márgenes invisibles) y `GetWindowRect` (para apps con *custom chrome*).
* **Pantalla completa**: Captura todos los monitores activos.
* **Temp. 3s**: Descongela brevemente, inicia una cuenta regresiva de 3 segundos y vuelve a congelar.
* **Cancelar (Esc)** (o clic derecho / `Esc`): Cancela sin guardar.

> **Truco rápido de privacidad:** Mantén presionada la tecla `Shift` al soltar una selección rectangular (o al hacer clic sobre una ventana) para enviar esa captura directo al editor en **modo privado diferido**.

### 4. Tarjeta flotante post-captura (`FloatingCard`)

Tras una captura estándar, aparece una tarjeta en una esquina de la pantalla **sin robar el foco** de la app donde estás escribiendo (ideal para pegar de inmediato con `Ctrl+V`):

* **Miniatura:**
  * **Clic simple** → abre la captura en el editor.
  * **Arrastrar (`>= 6 px`)** → inicia un arrastre nativo de archivo (`CF_HDROP`) para soltar el PNG en un chat web o IDE.
* **Botones:** `Anotar`, `Copiar ruta`, `Carpeta`, `Eliminar` (borra entrada y PNG) y `×` (cerrar).
* **Auto-ocultado:** Desaparece tras `floating_card_timeout_secs` (6 s por defecto), pausándose mientras el puntero esté encima. Si la carpeta configurada pierde permisos de escritura, muestra el botón **Elegir carpeta** sin bloquear la copia al portapapeles.

### 5. Editor vectorial y atajos de herramientas

#### Atajos de herramientas y acciones

| Tecla / Atajo | Herramienta / Acción | Notas de uso |
| :--- | :--- | :--- |
| `V` | **Seleccionar** | Clic para seleccionar, arrastrar para mover, usar handles para redimensionar; doble clic o `Enter` en texto para editar |
| `T` | **Texto** | Clic en el lienzo para escribir; clic sobre un texto existente para **re-editarlo** |
| `A` | **Flecha** | Arrastrar desde el origen hacia el objetivo |
| `R` | **Rectángulo** | Arrastrar diagonalmente |
| `O` | **Elipse / Círculo** | Arrastrar para encuadrar |
| `L` | **Línea** | Mantené `Shift` al arrastrar para trazar una horizontal a la altura inicial |
| `P` | **Lápiz** | Trazo a mano alzada |
| `H` | **Resaltador** | Usa una paleta flúor y se adapta al fondo de cada zona para mantener legible el texto en temas claros y oscuros. Mantené `Shift` para resaltar en horizontal |
| `N` | **Pasos numerados (`1..N`)** | Clic para insertar círculos numerados secuenciales; se renumeran si deshaces |
| `B` | **Censura (`Solid` / `Mosaic`)** | Arrastrar sobre tokens o credenciales; toggle directo **Sólido / Mosaico** en la toolbar |
| `C` | **Recorte (`Crop`)** | Arrastrar para definir el área final no destructiva (`>= 8×8 px`); botón `✕ Crop` para limpiarlo |
| `Del` / `Backspace` | **Eliminar anotación** | Elimina la anotación seleccionada en modo `V` (reversible con `Ctrl+Z`) |
| `Flechas` / `Shift+Flechas` | **Desplazar (`Nudge`)** | Mueve la anotación seleccionada `1 px` o `10 px` |
| `Ctrl+Rueda` / `Ctrl++` / `Ctrl+-` / `Ctrl+0` | **Zoom** | Zoom manual centrado en el cursor (`15%–800%`) o restablecer ajuste (`Ctrl+0`) |
| `Rueda` / `Espacio+drag` / `Botón medio` | **Paneo** | Desplaza el lienzo (`Shift+rueda` para desplazamiento horizontal) |
| `Ctrl+Z` | **Deshacer** | Hasta `100` pasos |
| `Ctrl+Y` / `Ctrl+Shift+Z` | **Rehacer** | — |
| `Ctrl+C` | **Copiar imagen** | Fuerza exportación y publicación en portapapeles + disco |
| `Enter` | **Confirmar modo privado / censuras** | Quema censuras de forma irreversible y publica (solo fuera de edición de texto) |
| `Esc` | **Cancelar / Cerrar** | Cancela arrastre → limpia selección → cierra el editor |

#### Controles del cuadro de texto (`T`)

* `Enter`: Inserta un salto de línea dentro de la etiqueta.
* `Ctrl+Enter` o clic fuera: Confirma el texto y lo renderiza con DirectWrite.
* `Esc`: Cancela la edición de texto sin guardar cambios (si re-editabas un texto y lo dejas vacío al confirmar, lo elimina).

#### Paleta, arrastre y publicación automática en el editor

* En la barra superior puedes alternar 5 colores (`Rojo`, `Cian`, `Amarillo`, `Verde`, `Blanco`, aplicables también a la anotación seleccionada), 3 grosores (`3`, `5`, `8 px`), toggle **Sólido / Mosaico** (visible en censura/modo privado), `Deshacer`, `Rehacer`, `✕ Crop` (cuando hay recorte), `Copiar`, `Ruta`, **Arrastrar** (`CF_HDROP` en capturas estándar) y `Confirmar` (en modo privado o con censuras pendientes).
* En capturas estándar sin censuras pendientes, al cambiar de ventana (`WM_ACTIVATE(WA_INACTIVE)`) o cerrar el editor se guardan los cambios en disco y se actualiza el portapapeles **solo si** seguís siendo dueño de la secuencia del portapapeles (`GetClipboardSequenceNumber`) y no cambiaste a modo ruta (`Copiar ruta`). Los cambios pasivos excluyen historial `Win+V`.
* En capturas con **censuras sin confirmar** o **modo privado diferido**, la exportación automática queda bloqueada hasta que confirmes con `Confirmar`, `Enter`, `Ctrl+C` o `Copiar ruta`. Al confirmar, `burn_redactions()` sobrescribe irreversiblemente los píxeles originales y limpia el historial `Undo/Redo` de esas censuras. Si cierras o inicias otra captura sin confirmar en modo privado, la sesión se descarta sin escribir nada a disco ni portapapeles.

### 6. Visor de historial

* Abre con `< 10 ms` leyendo `index.json` y decodificando `thumb.png` **solo para las tarjetas visibles** al hacer scroll con la rueda del mouse.
* Cada tarjeta muestra fecha/hora, dimensiones, etiqueta **Censurada** si tuvo quemado de credenciales y las acciones:
  * **Clic en miniatura** o botón **Editar**: Abre en el editor para retocar texto, flechas o formas (las censuras quemadas ya no pueden revertirse). Re-abrir desde el historial resetea el rastreo de portapapeles para no sobrescribir lo que tengas copiado fuera hasta que pulses `Ctrl+C`.
  * **Arrastrar miniatura (`>= 6 px`)**: Inicia arrastre OLE (`CF_HDROP`).
  * **Copiar**: Copia la imagen compuesta al portapapeles.
  * **Ruta**: Copia la ruta formateada Windows/WSL (si el PNG fue borrado, lo re-exporta primero).
  * **×**: Elimina la entrada del historial (pregunta si también deseas borrar el PNG público).
* **Reconciliación externa:** Si borraste el PNG desde el Explorador, te ofrece re-exportarlo o limpiar la entrada; si el PNG fue modificado externamente (hash SHA-256 distinto), te advierte y permite exportar tus nuevas ediciones como archivo nuevo para no pisar tus cambios externos.

---

## Configuración y rutas en disco

* **Carpeta pública por defecto:** `%USERPROFILE%\Pictures\SnippingToolRust\` (solo PNGs finales, configurable desde el tray).
* **Datos internos:** `%LOCALAPPDATA%\SnippingToolRust\`
  * `config.toml`: Preferencias de la aplicación (`schema_version = 1`).
  * `index.json`: Índice del historial (`schema_version = 1`).
  * `history\<uuidv7>\`: `entry.json` (anotaciones no sensibles + `crop_rect` + metadata), `base.png` (resolución nativa ya saneada) y `thumb.png` (máximo 320 px de ancho).
  * `logs\app.YYYY-MM-DD.log` (retención de 7 días) y `logs\crash.log`.

Ejemplo completo de `config.toml` con sus valores predeterminados:

```toml
schema_version = 1
output_dir = "C:\\Users\\TuUsuario\\Pictures\\SnippingToolRust"
custom_hotkey = "Ctrl+Shift+S"
private_capture_hotkey = "Ctrl+Alt+Shift+S"
history_hotkey = "Ctrl+Shift+H"
capture_print_screen = false
print_screen_backup = "NotSet"
history_limit = 50
cli_path_format = "Windows"          # "Windows" | "Wsl"
redaction_style = "Solid"            # "Solid" | "Mosaic"
floating_card_corner = "BottomRight" # "BottomRight" | "BottomLeft" | "TopRight" | "TopLeft"
floating_card_timeout_secs = 6

[export]
# max_long_edge_px = 1600            # Opcional: reduce PNG público y portapapeles conservando base.png al 100%
```

---

## Arquitectura del workspace y pruebas

El workspace se organiza como un DAG estricto de 5 crates:

| Crate | Ruta | Responsabilidad |
| :--- | :--- | :--- |
| `snip-core` | [crates/core](./crates/core) | Dominio puro sin Win32/GUI: tipos físicos/lógicos, `Document`, `CommandStack`, `StateMachine`, formato CLI y 3 puertos (`CapturePort`, `ClipboardPort`, `StoragePort`). |
| `snip-render` | [crates/render](./crates/render) | Direct2D + DirectWrite unificado (`scene.rs`, `export.rs`, `device.rs` sin WIC): composición interactiva, `OffscreenRenderer` GPU con fallback WARP, `burn_redactions`, PNG, `CF_DIBV5` y thumbnails. |
| `snip-platform-win` | [crates/platform-win](./crates/platform-win) | DXGI 1.5 por adaptador, HDR→SDR zero-copy + costura multi-DPI, caché de topología, `DWMWA_EXTENDED_FRAME_BOUNDS` + proceso, `RegisterHotKey` + rollback Registro, autostart `HKCU\...\Run`, tray, portapapeles STA y OLE `CF_HDROP`. |
| `snip-storage` | [crates/storage](./crates/storage) | Persistencia pura en Rust (0 `unsafe`): escritura atómica con reintentos, `config.toml`, `index.json` reconstruible y retención FIFO del historial. |
| `snip-app` | [crates/app](./crates/app) | Binarios `snipping-tool` y `poc_gate`, loop `GetMessageW`, `CaptureWorker` + `ExportWorker` (*latest-wins*), `AppCoordinator`, spans `tracing` y ventanas UI Win32 (`Overlay`, `Countdown`, `FloatingCard`, `Editor`, `HistoryWindow`). |

### Comandos de verificación

```powershell
# Formato y clippy estricto
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Suite automatizada del workspace (unitarias, almacenamiento, render WARP, DWM/hotkeys, orquestación)
cargo test --workspace

# Prueba real del portapapeles de Windows (muta el portapapeles del sistema; correr serializada)
cargo test -p snip-platform-win -- --ignored --test-threads=1
```

---

## Límites conocidos

* **Bloqueo UIPI en drag-and-drop hacia terminales elevadas:** Windows bloquea silenciosamente `DoDragDrop` si arrastras un archivo desde una app normal hacia una terminal o IDE ejecutándose como Administrador. Usa **Copiar ruta** en ese caso (`CF_UNICODETEXT` sí funciona).
* **Ventanas protegidas (DRM / `WDA_EXCLUDEFROMCAPTURE`):** Gestores de contraseñas o contenido protegido aparecen en negro en capturas DXGI por política del sistema operativo.
* **`explorer.exe` reteniendo `Print Screen`:** En algunas sesiones de Windows 11, desactivar `PrintScreenKeyForSnippingEnabled` requiere alternar la opción en **Configuración → Accesibilidad → Teclado** o reiniciar sesión si `RegisterHotKey(VK_SNAPSHOT)` devuelve error `1409`.
