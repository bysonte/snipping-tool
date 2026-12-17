# Snipping Tool en Rust para Flujos con Agentes de IA

*   **Author:** Guillermo Basombrío
*   **Status:** Proposed
*   **Date:** 2026-12-16

--------------------------------------------------------------------------------

## Overview

Aplicación nativa de escritorio para Windows 10 (build 19041+) y Windows 11 escrita en Rust que reemplaza a Windows Snipping Tool con presupuestos estrictos de memoria (<25 MB de RAM y 0% de uso de GPU en reposo) y baja latencia de activación para desarrolladores que envían capturas anotadas a agentes de IA.

La aplicación corre residente en la bandeja del sistema, captura entornos multi-monitor con escalado DPI mixto y HDR mediante DXGI 1.5, y sigue un flujo en dos etapas inspirado en CleanShot (utilidad de capturas de macOS con tarjeta flotante post-captura y barra compacta). Al completar un recorte, la imagen SDR queda disponible en el portapapeles y en disco junto a una tarjeta flotante sin robo de foco (`WS_EX_NOACTIVATE`) que permite pegar de inmediato en un chat IA, copiar la ruta de archivo (Windows o WSL) para una CLI, arrastrar el archivo o abrir un editor vectorial con texto editable, numeración de pasos, censura irreversible de credenciales e historial local.

## The Problem

Los desarrolladores que trabajan a diario con agentes de IA en chats web, IDEs y terminales CLI necesitan capturar fragmentos de pantalla, señalar elementos concretos, redactar indicaciones cortas sobre la imagen y ocultar credenciales visibles en segundos. Las opciones existentes en Windows fallan en tres puntos de este flujo:

1.  **Windows 11 Snipping Tool penaliza latencia y carece de primitivas clave:** Presenta arranque lento del overlay y del editor (stack WinUI 3), congelamientos intermitentes y no ofrece herramienta nativa de texto editable, marcadores numerados (`1, 2, 3...`), censura rápida independiente de OCR ni copia directa de ruta de archivo para agentes CLI.
2.  **Las utilidades existentes priorizan versatilidad sobre densidad mínima de interfaz:** ShareX, Flameshot y Snipaste exponen múltiples barras de herramientas y menús multipropósito que alargan el ciclo captura → anotación → entrega.
3.  **Las APIs heredadas de captura fallan en hardware moderno:** Las capturas GDI o de 8 bits en configuraciones multi-monitor con DPI mixto y HDR producen recorte de altas luces o desaturación en HDR y desfases de coordenadas entre monitores. Al mismo tiempo, compartir capturas de terminales e IDEs con agentes externos exige censura irreversible que no deje credenciales en disco ni en el historial del portapapeles (`Win+V`).

La solución propuesta es un binario nativo en Rust acotado al ciclo **capturar → anotar/censurar → entregar a un agente IA**, validado primero mediante una compuerta PoC autónoma y entregado en 3 hitos incrementales sobre una base gráfica DXGI 1.5 + Direct2D/DirectWrite desde el primer corte.

## Goals

*   **Consumo mínimo en reposo:** Proceso residente de instancia única en la bandeja del sistema con objetivo de <25 MB de working set privado, 0% de uso de GPU y sin recursos GPU asignados en estado `Idle`.
*   **Latencia de activación acotada:** Presupuesto objetivo desde la pulsación del atajo (`Print Screen` o atajo global configurable) hasta el overlay congelado listo para seleccionar inferior a 100 ms, con adquisición de frame en caliente inferior a 16 ms para congelar menús desplegables y tooltips antes de que desaparezcan.
*   **Soporte multi-monitor, DPI mixto y HDR:** Compatibilidad oficial en Windows 10 (build 19041 / versión 2004 o superior) y Windows 11 con múltiples monitores, selección sin desfase de coordenadas (`PerMonitorV2`), normalización continua de recortes cruzados entre DPIs distintos y conversión HDR→SDR por monitor mediante `SDRWhiteLevel`, `D2D1HdrToneMap` y `D2D1ColorManagement`.
*   **Modos de captura:** Área rectangular, pantalla completa, ventana individual (recortada desde el frame congelado usando `DWMWA_EXTENDED_FRAME_BOUNDS` y excluyendo ventanas `DWMWA_CLOAKED`) y temporizador configurable (3 s / 5 s / 10 s previo al congelado).
*   **Entrega a agentes IA (GUI y CLI):** Publicación atómica en portapapeles (`PNG` + `CF_DIBV5`), guardado atómico en una carpeta configurable que contenga únicamente PNGs finales (sin archivos temporales ni sidecars), tarjeta flotante sin robo de foco (`WS_EX_NOACTIVATE`), copia en 1 clic de la ruta del archivo (formato Windows o WSL) y arrastre saliente (`CF_HDROP`) hacia chats o terminales.
*   **Editor vectorial acotado:** Texto editable multilínea mediante control Win32 nativo (`EDIT`/`RichEdit`) efímero renderizado con `IDWriteTextLayout` al confirmar, flechas, formas geométricas (rectángulo, elipse, línea), lápiz a mano alzada, resaltador, numeración secuencial de pasos (`1..N`), recorte no destructivo (`crop`) y Undo/Redo sin bloquear el hilo UI durante codificación ni disco y sin saturar `Win+V`.
*   **Censura irreversible de credenciales:** Herramienta de redacción rápida (bloque sólido opaco por defecto o mosaico de bloques de 16 px) editable en RAM durante la sesión activa, pero quemada de forma irreversible en `base.png`, `thumb.png` y el PNG público al persistir, junto con un flujo de captura privada diferida que no escribe a disco ni portapapeles hasta confirmación explícita.
*   **Historial navegable y re-editable:** Visor con objetivo de apertura <10 ms (límite configurable inicial de 50 capturas) basado en thumbnails para re-copiar imagen/ruta o re-editar anotaciones no sensibles, respaldado por almacenamiento interno versionado independiente de la carpeta del usuario.
*   **Integración con Windows y diagnóstico local:** Uso exclusivo de `RegisterHotKey` con desactivación asistida de `PrintScreenKeyForSnippingEnabled` y restauración automática al desactivar la opción o ejecutar `--restore-print-screen`, degradación independiente ante errores de disco o portapapeles, logs locales rotativos con métricas de latencia y acción «Copiar diagnóstico» en el tray.

## Non-Goals

*   Grabación de video de pantalla y exportación a GIF.
*   OCR, extracción de texto, copiado como tabla o redacción automática basada en reconocimiento de texto.
*   Selector de color (cuentagotas).
*   Recorte a mano alzada (lazo libre), regla/transportador, emojis, lector de códigos QR, búsqueda visual (Bing) y encuadre automático con IA.
*   Captura de contenido ocluido detrás de otras ventanas vía `Windows.Graphics.Capture` (WGC) / WinRT en v1.
*   Hooks globales de teclado de bajo nivel (`WH_KEYBOARD_LL`).
*   Ventana gráfica completa de preferencias (`settings_dialog`) o instalador MSI/Inno en v1 (las opciones viven en el menú del tray, `IFileOpenDialog` y `config.toml`; el rollback de `Print Screen` se expone vía menú y `--restore-print-screen`).
*   Soporte para Windows 10 anterior al build 19041 (2004), macOS o Linux.
*   Sincronización en la nube, cuentas de usuario o envío de telemetría externa.

## Open Questions

Hipótesis técnicas abiertas sujetas a la compuerta de validación **Fase 0 (`poc_gate`)** antes de iniciar el Hito 1:

*   **Hipótesis PoC 1 (Latencia DXGI fría vs. caliente):** Validar en hardware con GPU híbrida (p. ej. Optimus) si el TTL de 30–60 s sobre el `ID3D11Device` base sostiene `<16 ms` en capturas consecutivas y `<100 ms` totales desde estado frío manteniendo `<25 MB` RAM y `0%` uso de GPU tras expirar el TTL. *Plan B si falla:* mantener el `ID3D11Device` base sin duplicación abierta si su working set real resulta `<25 MB` y `0%` GPU.
*   **Hipótesis PoC 2 (Fidelidad del grafo HDR→SDR en monitores reales):** Validar en un monitor HDR activo que la cadena de 3 efectos Direct2D (`WhiteLevelAdjustment` en nits → `HdrToneMap` → `ColorManagement` lineal→sRGB) iguala visualmente el escritorio SDR sin recorte ni oscurecimiento de medios tonos. *Plan B si falla:* sustituir la pasada por un compute/pixel shader HLSL equivalente sobre el mismo `ID3D11Device`.
*   **Hipótesis PoC 3 (Integración visual del control `EDIT`/`RichEdit` efímero sobre Direct2D):** Verificar que la superposición del control hijo nativo Win32 sobre el lienzo Direct2D en monitores con DPI mixto alinea fuente y métricas con `IDWriteTextLayout` al confirmar sin parpadeo perceptible. *Plan B si falla:* usar `RichEdit` windowless (`ITextServices`) sobre el propio contexto Direct2D.

## Critical User Journeys (CUJs)

### CUJ 1: Captura rápida y pegado inmediato en un chat de IA (sin pérdida de foco)

*   **Given:** La aplicación está residente en la bandeja del sistema en Windows 11 con `Print Screen` asignado, carpeta de capturas configurada y el cursor activo dentro de un chat de IA (navegador o IDE).
*   **When:** El usuario pulsa `Print Screen`, arrastra un rectángulo sobre una región de la pantalla y suelta el botón del mouse.
*   **Then:** Las pantallas se congelan dentro del presupuesto de `<16 ms` (caliente) / `<100 ms` total antes de mostrar el overlay; al soltar, la captura SDR queda copiada atómicamente en el portapapeles (`PNG` + `CF_DIBV5`) desde el hilo UI STA y guardada de forma atómica en la carpeta configurada con nombre sin espacios; aparece una tarjeta flotante en una esquina sin robar el foco del chat; el usuario pulsa `Ctrl+V` y pega la imagen sin cerrar ventanas ni usar `Alt+Tab`.

### CUJ 2: Anotación con texto, flechas y pasos numerados + envío a agente CLI

*   **Given:** El usuario tomó una captura, tiene visible la tarjeta flotante (o abrió el editor) y trabaja en una terminal con un agente CLI (PowerShell o WSL).
*   **When:** Hace clic en *Anotar*, agrega una flecha, tres marcadores numerados (`1`, `2`, `3`) y una caja de texto multilínea con acentos/IME indicando qué cambiar, presiona `Ctrl+Z` sobre un trazo erróneo y pulsa *Copiar ruta* (o arrastra la tarjeta hacia una terminal no elevada).
*   **Then:** El lienzo mantiene fluidez interactiva sin bloquear el hilo UI durante codificación ni escritura en disco, y no inunda `Win+V` con estados intermedios; al pulsar *Copiar ruta* o iniciar arrastre se fuerza el flush en disco antes de escribir la ruta formateada (Windows o WSL según perfil) en `CF_UNICODETEXT`; el agente CLI lee el PNG final íntegro con todas las anotaciones.

### CUJ 3: Captura privada diferida con credenciales visibles y censura irreversible

*   **Given:** En pantalla aparece una terminal con variables de entorno y API keys visibles.
*   **When:** El usuario invoca el flujo diferido (atajo de captura privada o modificador `Shift` al soltar en el overlay), selecciona el área, dibuja bloques de censura opaca/mosaico sobre los tokens, ajusta uno con `Ctrl+Z` antes de confirmar y confirma la publicación (`Ctrl+C` / `Enter` / botón Confirmar).
*   **Then:** Antes de la confirmación explícita no se escribe ningún archivo a disco ni al portapapeles (`0` fugas en `t=0` ni en `Win+V`); durante la sesión en RAM los bloques son editables y reversibles; al confirmar, los píxeles bajo cada bloque se queman de forma irreversible en `base.png`, `thumb.png` y el PNG público, publicando el portapapeles con `CanIncludeInClipboardHistory = 0` y `CanUploadToCloudClipboard = 0`. Ningún archivo en la carpeta del usuario ni en `%LOCALAPPDATA%` conserva los píxeles originales de las credenciales.

### CUJ 4: Captura multi-monitor con HDR, DPI mixto, ventana y temporizador

*   **Given:** El usuario tiene un monitor principal 4K HDR al 150% y un monitor secundario 1080p SDR al 100%, y necesita capturar un menú desplegable que se cierra al perder foco, una selección cruzada entre ambos monitores o una ventana visible específica.
*   **When:** (a) Inicia el temporizador de 3 s, abre el menú desplegable y espera a que llegue a 0 para recortar sobre el monitor HDR; (b) arrastra un recorte cruzando ambos monitores; o (c) elige captura de ventana y hace clic sobre una ventana visible en el monitor secundario.
*   **Then:** El indicador del temporizador no roba foco ni aparece en la captura y puede cancelarse con `Esc`; al llegar a 0 congela el menú abierto; los colores del monitor HDR se convierten a SDR sin recorte de altas luces ni oscurecimiento de medios tonos; el recorte cruzado proyectado en espacio lógico DIP compone un rectángulo continuo sin saltos de altura; y la captura de ventana recorta únicamente los límites visuales reales (`DWMWA_EXTENDED_FRAME_BOUNDS`) desde el frame congelado sin márgenes DWM invisibles ni ventanas ocultas.

### CUJ 5: Reabrir una captura desde el historial y re-editar anotaciones

*   **Given:** Existen hasta 50 capturas previas en el historial (incluyendo una captura censurada con flechas y texto) y el usuario borró manualmente uno de los PNGs desde el Explorador de Windows.
*   **When:** El usuario abre el historial desde la bandeja del sistema, selecciona la captura censurada para corregir una errata en una etiqueta de texto y luego selecciona la entrada cuyo PNG fue borrado externamente.
*   **Then:** El historial abre con objetivo `<10 ms` leyendo únicamente el índice y thumbnails; en la captura censurada puede editar texto y flechas pero no revertir ni mover los bloques de censura ya quemados; al actualizar la edición el archivo se actualiza atómicamente (sin pisar el portapapeles externo salvo acción explícita de copiado); y la entrada huérfana permite re-exportar desde `base.png` + `entry.json` (usando `output_dir` vigente si el anterior no existe) o quitar la entrada sin fallo.

### CUJ 6: Configuración reversible de `Print Screen` y tolerancia a fallos de disco/portapapeles

*   **Given:** En Windows 11 `Print Screen` está inicialmente asignado a Snipping Tool nativa, o durante una captura la carpeta de destino pierde permisos mientras otra app bloquea transitoriamente el portapapeles.
*   **When:** (a) El usuario activa el reemplazo de `Print Screen` desde el tray y luego lo desactiva o ejecuta `snipping-tool.exe --restore-print-screen`; o (b) toma una captura mientras la carpeta configurada no tiene permisos de escritura.
*   **Then:** En (a), la app detecta el conflicto, respalda el estado previo en `config.toml`, notifica si `explorer.exe` aún retiene `VK_SNAPSHOT` (manteniendo activo el atajo alternativo) y restaura el valor original al desactivar o ejecutar `--restore-print-screen`; en (b), el portapapeles recibe igualmente la imagen desde el hilo STA sin esperar a disco, se muestra un aviso accionable para re-elegir carpeta mediante `IFileOpenDialog` y el error queda registrado en el log rotativo local accesible desde «Copiar diagnóstico».

## Technical Plan (Architecture)

### 1. Estructura del Cargo Workspace y fronteras modulares

La aplicación se estructura como un Cargo Workspace acíclico (DAG estricto) de 5 crates:

```text
                        +-----------------------------+
                        |         crates/app          |
                        | AppCoordinator, UI Win32    |
                        | Overlay, Card, Editor,      |
                        | History UI, Tracing         |
                        +------+-------+-------+------+
                               |       |       |
              +----------------+       |       +----------------+
              v                        v                        v
     +------------------+     +--------------------+     +------------------+
     |  crates/render   |     | crates/platform-win|     |  crates/storage  |
     | Direct2D +       |     | DXGI 1.5 + HDR->SDR|     | Rust puro (0 FFI)|
     | DirectWrite      |     | DPI/DWM, Hotkeys,  |     | config.toml      |
     | (preview/export, |     | Tray, Clipboard,   |     | PNGs atómicos    |
     | DIBV5 + PNG,     |     | OLE CF_HDROP,      |     | history/<id>/*   |
     | fallback WARP)   |     | IFileOpenDialog    |     | límite 50        |
     +--------+---------+     +---------+----------+     +--------+---------+
              |                         |                         |
              +-------------------------+-------------------------+
                                        v
                        +-----------------------------+
                        |         crates/core         |
                        | Physical/Logical DIP types  |
                        | Document, Annotations,      |
                        | CommandStack (Undo/Redo),   |
                        | StateMachine, Ports (3)     |
                        | (0 deps Win32 / GUI)        |
                        +-----------------------------+
```

*   **`crates/core`**: Rust puro sin dependencias de Windows ni UI. Define tipos nominales (*newtypes*) geométricos sin conversión implícita (`PhysicalPoint`, `PhysicalRect`, `LogicalPoint`, `LogicalRect`, `DpiScale`, `MonitorId`, `CaptureId`, `AnnotationId`), el modelo de documento (`Document`, `Annotation`, `RedactionRegion`), la pila de comandos `CommandStack` (`MAX_UNDO_STEPS = 100`), la máquina de estados pura (`transition(state, event)`) y únicamente 3 traits de puerto donde se requieren mocks reales en pruebas (`CapturePort`, `ClipboardPort`, `StoragePort`).
*   **`crates/platform-win`**: Concentra la integración con el sistema operativo Windows 10 (build 19041+) y Windows 11: captura DXGI 1.5 por adaptador propietario, grafo Direct2D de conversión HDR→SDR y costura multi-DPI sobre el mismo adaptador de captura, caché de topología (`PerMonitorV2`, `QueryDisplayConfig`), enumeración de ventanas DWM, `RegisterHotKey` + respaldo/restauración de `PrintScreenKeyForSnippingEnabled`, ícono/menú en bandeja, instancia única (`CreateMutexW`), escritor atómico de portapapeles, `DoDragDrop` OLE (`CF_HDROP`) y `IFileOpenDialog`. Emite hacia el resto del workspace únicamente buffers SDR inmutables en RAM (`Arc<RgbaBuffer>`).
*   **`crates/render`**: Motor unificado **Direct2D + DirectWrite** sobre D3D11 (sin WIC) para renderizado del lienzo interactivo y rasterización offscreen a PNG (crate `png`) y `CF_DIBV5`, unificando métricas y layout de texto entre pantalla y exportación. Usa `D2D1_FACTORY_TYPE_MULTI_THREADED` con `ID2D1DeviceContext` separados por hilo (UI STA vs `ExportWorker`) y fallback WARP ante `DXGI_ERROR_DEVICE_REMOVED` o pruebas headless.
*   **`crates/storage`**: Rust puro sin dependencia de `windows` ni `unsafe`. Gestiona `config.toml`, escritura atómica mediante archivo temporal + `File::sync_all()` + `std::fs::rename()` (con reintentos sobre `raw_os_error()` para bloqueos transitorios) e historial plano en `%LOCALAPPDATA%` con límite configurable de 50 capturas.
*   **`crates/app`**: Binario ejecutable (`snipping-tool.exe`) y spike autónomo previo (`poc_gate`). Depende únicamente del subset de ventana/mensajes Win32 necesario para el host UI STA (`Overlay`, `Countdown`, `FloatingCard`, `Editor`, `HistoryWindow`), delegando OLE, DWM bounds, exclusión de captura, hotkeys y diálogos de sistema a `crates/platform-win`, e inicializando los logs locales rotativos (`tracing`).

### 2. Modelo de hilos, apartamentos COM y propiedad de memoria GPU

Al retirar WGC/WinRT en v1, desaparece la dependencia WinRT MTA; se mantienen tres hilos con fronteras de propiedad estrictas y cero intercambio de texturas GPU entre adaptadores o hilos:

```text
[Hilo Principal — UI STA (OleInitialize)]
  |-- Message loop Win32, HWND_MESSAGE (despertador WM_APP + N desde workers)
  |-- Tray (menú + configuración), RegisterHotKey, WM_DISPLAYCHANGE
  |-- Overlay por HMONITOR, Countdown, FloatingCard (WS_EX_NOACTIVATE), Editor (+ EDIT hijo), History UI
  |-- Direct2D / DirectWrite (ID2D1DeviceContext exclusivo STA, creado bajo demanda)
  |-- Único dueño de Win32 Clipboard (OpenClipboard..CloseClipboard + GetClipboardSequenceNumber)
  |-- DoDragDrop OLE STA (SHParseDisplayName -> SHBindToParent -> GetUIObjectOf + IDropSource)
  |
  +---> [CaptureRequest] ---> [Hilo CaptureWorker]
  |                             |-- DXGI 1.5 DuplicateOutput1 (1 D3D11Device + ID2D1Device por adaptador)
  |                             |-- Grafo GPU HDR->SDR (nits + HdrToneMap + ColorManagement)
  |                             |-- Costura multi-DPI en espacio lógico DIP -> readback Arc<RgbaBuffer>
  |
  +---> [ExportRequest(rev)] -> [Hilo ExportWorker (ID2D1DeviceContext offscreen propio / WARP)]
                                  |-- Quema irreversible de RedactionRegions sobre base saneada
                                  |-- Rasterizado Direct2D offscreen -> PNG (Compression::Fast) + DIBV5 + thumb
                                  |-- Escritura atómica en output_dir y %LOCALAPPDATA% (std::fs::rename)
                                  |-- Envía ClipboardPayload (PNG + DIBV5) al hilo UI STA vía WM_APP
```

*   **Ciclo de vida de recursos GPU y RAM:** `IDXGIOutputDuplication`, swapchains de overlay/editor y texturas a resolución completa se liberan al volver a `Idle` (0% de uso de GPU). El `ID3D11Device` base de captura aplica un TTL deslizante de inactividad (30–60 s) antes del teardown total para sostener el presupuesto objetivo `<16 ms` en capturas consecutivas y `<25 MB` RAM / 0 recursos GPU en reposo sostenido.
*   **Único dueño del portapapeles:** `ExportWorker` nunca invoca `OpenClipboard`. Envía los bytes codificados al hilo UI STA mediante `PostMessageW` sobre `HWND_MESSAGE` + canal `mpsc`; el hilo STA ejecuta `OpenClipboard` y compara `GetClipboardSequenceNumber()` **dentro** de la sección crítica, eliminando condiciones de carrera TOCTOU y evitando que fallos de disco bloqueen el portapapeles.

### 3. Máquina de estados, captura privada y política de reentrancia

```text
           hotkey (timer)                  t = 0 / Esc cancela
  Idle --------------------> Countdown ----------------------------+
   |                             | (Esc / nuevo hotkey -> Idle)    |
   | hotkey inmediato            +--------------------> Idle       v
   +---------------------------------------------------------> Capturing (DXGI)
                                                                   |
                   +------ (error / Esc) --------------------------+
                   v                                               v
                 Idle <---- (Esc / cancelar) ------------- FrozenOverlay
                   ^                                        |    |    |
                   |            +--(botón Temporizador)-----+    |    +--(captura privada / Shift)---+
                   |            v                                |                                   |
                   |        Countdown                            | (confirmar normal)                |
                   |                                             v                                   |
                   +<---- (timeout / cerrar) ------------- FloatingCard (WS_EX_NOACTIVATE)          |
                   |                                             |                                   |
                   |                                             | (clic "Anotar")                   |
                   |                                             v                                   v
                   +<---- (cerrar tras flush / descartar) ---- Editor / EditorPrivateDeferred <------+
                   ^
                   +<---- (abrir/cerrar desde tray) ---------- History (modeless)
```

*   **Temporizador previo al congelado:** Ya sea disparado desde el menú del tray o al elegir *Temporizador* en la barra del `FrozenOverlay` (que descongela y destruye los overlays antes de iniciar la cuenta), `Countdown` corre **antes** de congelar el escritorio. Su ventana usa estilos `WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST` y exclusión de captura vía `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`. Como una ventana sin foco no recibe `WM_KEYDOWN`, `Countdown` registra temporalmente `RegisterHotKey(..., 0, VK_ESCAPE)` al entrar y lo desregistra al salir (con fallback a cancelar por nuevo hotkey o clic en tray si `Esc` está ocupado).
*   **Matriz de reentrancia y privacidad:**
    *   `Countdown` + nuevo hotkey: cancela el temporizador y vuelve a `Idle`.
    *   `Capturing` + nuevo hotkey: ignora el evento mientras finaliza la adquisición en curso.
    *   `FrozenOverlay` + nuevo hotkey: cancela el overlay y vuelve a `Idle`.
    *   `FloatingCard` + nuevo hotkey: conserva la captura previa (ya persistida) y entra en `Capturing`.
    *   `Editor` (modo estándar) + nuevo hotkey: despacha el snapshot actual de `Document` en RAM a `ExportWorker` de forma asíncrona (sin bloquear la entrada a `Capturing`), cierra el editor y captura.
    *   `EditorPrivateDeferred` (sin confirmar) + nuevo hotkey / `Esc` / `WM_CLOSE`: **descarta la sesión en RAM sin escribir disco ni portapapeles** (nunca auto-publica secretos sin confirmar).
    *   `History` + nuevo hotkey: oculta/mantiene `History` sin bloquear `Capturing`; abrir una captura desde `History` cierra cualquier `FloatingCard` activa.


### 4. Pipeline de captura DXGI 1.5, HDR→SDR y geometría multi-DPI

1.  **Caché de topología (`DisplayTopologyCache`):** Mapea cada `HMONITOR` con su rectángulo físico (`MONITORINFOEXW::rcMonitor`), nombre de dispositivo (`szDevice`), DPI X/Y (`GetDpiForMonitor`), `IDXGIOutput6` (correlacionado vía `IDXGIFactory6::EnumAdapters1` → `EnumOutputs` comparando `DXGI_OUTPUT_DESC::Monitor == hmonitor`), `ColorSpace`, `MaxLuminance` y `SDRWhiteLevel` (correlacionado vía `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` + `DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME`). Se invalida únicamente ante `WM_DISPLAYCHANGE`.
2.  **Adquisición DXGI 1.5 por adaptador:** Por cada adaptador dueño de salida, `CaptureWorker` crea el `ID3D11Device` con `D3D11_CREATE_DEVICE_BGRA_SUPPORT` e invoca `IDXGIOutput5::DuplicateOutput1` (`R16G16B16A16_FLOAT` / `B8G8R8A8_UNORM`). El bucle de adquisición descarta frames vacíos (`LastPresentTime == 0 && AccumulatedFrames == 0`) o `DXGI_ERROR_WAIT_TIMEOUT` dentro de un presupuesto acotado, copia la textura a una superficie privada (`CopyResource`) y libera el frame mediante guard RAII (`ReleaseFrame()`). Ante `DXGI_ERROR_ACCESS_LOST`, reconstruye el duplicador con 1 reintento y reporta error accionable si persiste (p. ej. adaptador virtual/RDP).
3.  **Conversión HDR→SDR (3 efectos Direct2D en GPU, presupuesto objetivo `<2 ms`):** Sobre el mismo `ID3D11Device` del adaptador con precisión `D2D1_BUFFER_PRECISION_16BPC_FLOAT`, si la salida es scRGB lineal FP16 se encadenan:
    1.  `CLSID_D2D1WhiteLevelAdjustment`: `INPUT_WHITE_LEVEL = 80.0`, `OUTPUT_WHITE_LEVEL = (sdr_white_level as f32 / 1000.0) * 80.0` (nits).
    2.  `CLSID_D2D1HdrToneMap`: `INPUT_MAX_LUMINANCE = max_luminance` (fallback `1000.0` si reporta `0.0`), `OUTPUT_MAX_LUMINANCE = 80.0`, `DISPLAY_MODE = D2D1_HDRTONEMAP_DISPLAY_MODE_SDR`.
    3.  `CLSID_D2D1ColorManagement`: `DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709` → `DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709` antes de rasterizar al target SDR `DXGI_FORMAT_B8G8R8A8_UNORM`.
4.  **Overlay `PerMonitorV2` y costura multi-DPI geométricamente consistente:** Se crea un `HWND` borderless por `HMONITOR` sobre el plano de píxeles físicos.
    *   Si el recorte reside en un solo monitor, se copian píxeles físicos 1:1 sin interpolación.
    *   Si el recorte cruza dos o más monitores con distinto DPI, la selección se define en **espacio lógico DIP continuo** respecto al punto inicial (cada monitor proyectado por su `dpi_scale`). Para cada monitor intersectado se mapea su sub-rectángulo lógico a píxeles físicos nativos para muestrear a máxima resolución, y cada segmento con `monitor_dpi != ref_dpi` (siendo `ref_dpi` el DPI del monitor de inicio) se reescala en GPU (`HighQualityCubic`) a la escala común `ref_dpi`. Como todos los segmentos comparten altura en DIPs, sus alturas en píxeles coinciden exactamente al ensamblarse en el `Arc<RgbaBuffer>` SDR final.
5.  **Captura de ventana:** Se enumeran ventanas con `EnumWindows` aplicando los predicados: `IsWindowVisible`, `!IsIconic`, `DWMWA_CLOAKED == 0`, bounds > 0, PID distinto al propio y exclusión de clases de shell (`Progman`, `WorkerW`, `Shell_TrayWnd`). El hit-testing y el recorte utilizan `DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS)` directamente sobre el frame congelado de DXGI (`t=0`).

### 5. Modelo de documento, texto nativo y censura irreversible

El editor opera sobre un documento en coordenadas del bitmap base (`Arc<RgbaBuffer>` SDR), independiente del zoom:

```text
Document
 ├── capture_id: CaptureId (UUIDv7)
 ├── base_image: Arc<RgbaBuffer>          (SDR 8-bit saneado en RAM)
 ├── crop_rect: Option<PhysicalRect>      (no destructivo, reversible con Undo/Redo)
 ├── redactions: Vec<RedactionRegion>     (solo RAM en sesión activa; quemadas al persistir)
 │     └── RedactionRegion { id: AnnotationId, rect, style: Solid(ColorRgba8) | Mosaic { block_px: 16 } }
 ├── annotations: Vec<Annotation>         (persistibles en entry.json)
 │     ├── Text { id, rect, content, font_size_px, color: ColorRgba8, bg: TextBgStyle }
 │     ├── Arrow { id, start, end, stroke_px, color }
 │     ├── Shape { id, kind: Rect|Ellipse|Line, bounds, stroke_px, fill: Option<ColorRgba8>, color }
 │     ├── Freehand { id, points, stroke_px, color }
 │     ├── Highlighter { id, points, stroke_px, color }
 │     └── StepBadge { id, center, radius_px, color }   (numeración 1..N derivada por orden)
 └── history: CommandStack (máx. 100 comandos, deltas en KB)
```

*   **Orden determinista de composición (`crates/render`):** `BaseImage` → `redactions` → `annotations` en z-order → `crop_rect`.
*   **Texto editable mediante control nativo Win32:** Al crear o editar una anotación `Text`, `editor.rs` posiciona un control hijo nativo Win32 `EDIT` multilínea (o `RichEdit` `MSFTEDIT_CLASS`) sin bordes sobre el rectángulo del lienzo con la fuente escalada al zoom activo. Mientras el control hijo tiene foco, gestiona de forma nativa IME, teclas muertas, acentos, selección, navegación por palabras y portapapeles interno (desactivando atajos de herramienta de una tecla y precediendo a `Ctrl+C`/`Enter` globales; `Enter` = nueva línea, `Ctrl+Enter` / `Esc` / clic fuera = confirmar). Al confirmar, el control hijo se destruye y el texto se renderiza mediante `IDWriteTextLayout`, unificando métricas y trazado entre lienzo y PNG exportado.
*   **Numeración secuencial (`1..N`):** Derivada del orden de creación de los `StepBadge` activos; eliminar o deshacer un paso intermedio renumera automáticamente los restantes.
*   **Invariante de seguridad en censura:** Mientras existen `RedactionRegion` sin confirmar en RAM (o en `EditorPrivateDeferred`), se suspende toda publicación automática a disco y portapapeles (evitando que un `Ctrl+Z` sobre una censura re-escriba píxeles en claro). Al confirmar/publicar, `burn_redactions()` sobrescribe irreversiblemente los píxeles de `base_image` (bloque sólido opaco por defecto o mosaico promedio por celda de `16×16 px`), limpia las `redactions` de la pila `Undo` para impedir deshacerlas tras persistir, y genera `base.png`, `thumb.png` (ancho máximo 320 px sin upscale) y el PNG público únicamente desde esa base saneada.

### 6. Exportación en fronteras de sesión, portapapeles e interoperabilidad CLI

*   **Publicación por fronteras de sesión (sin saturar `Win+V`):**
    *   En captura estándar, la imagen inicial se publica una vez al soltar la selección (CUJ 1).
    *   Dentro de `Editor`, la exportación y actualización de disco/portapapeles se dispara únicamente en **eventos de frontera**: pérdida de foco de la ventana (`WM_ACTIVATE(WA_INACTIVE)` al cambiar al chat/terminal), acción explícita (`Ctrl+C`, *Copiar ruta*, inicio de `DoDragDrop`) o cierre del editor — salvo que haya censuras sin confirmar o modo `PrivateDeferred` activo, donde exige confirmación explícita (`Ctrl+C` / `Enter` / botón Confirmar).
    *   `ExportWorker` mantiene política *latest-wins* con `revision_id: u64` monotónico y ejecuta flush síncrono prioritario antes de *Copiar ruta*, `DoDragDrop` o cierre.
*   **Codificación única PNG + `CF_DIBV5`:** Sin WIC. `crates/render/src/export.rs` lee el render offscreen vía textura staging D3D11 / `ID2D1Bitmap1(CPU_READ)`, aplica el tope opcional `export.max_long_edge_px` de forma consistente tanto al PNG público como al payload del portapapeles (manteniendo `base.png` en resolución nativa 100%), codifica PNG con el crate `png` (`Compression::Fast`) y serializa `CF_DIBV5` (`BITMAPV5HEADER` de 124 B, `BI_BITFIELDS`, máscaras BGRA, `LCS_sRGB`, filas bottom-up `bV5Height > 0` y conversión de alfa premultiplicado a recto/opaco).
*   **Portapapeles Win32 en el hilo UI STA:**
    *   **Copiar imagen:** Abre el portapapeles con reintentos acotados y publica atómicamente formato registrado `"PNG"` + `CF_DIBV5` (sin `CF_HDROP`). En actualizaciones automáticas por `WA_INACTIVE` o en capturas privadas/censuradas, añade `CanIncludeInClipboardHistory = DWORD(0)` y `CanUploadToCloudClipboard = DWORD(0)` para no saturar `Win+V` ni filtrar a Cloud Clipboard.
    *   **Propiedad (`GetClipboardSequenceNumber`) y `clipboard_mode`:** `AppCoordinator` rastrea `clipboard_mode: Image | Path` y `last_clipboard_seq`. Al re-publicar desde `Editor`, verifica `GetClipboardSequenceNumber() == last_clipboard_seq` **dentro** de `OpenClipboard..CloseClipboard` y solo sobrescribe si `clipboard_mode == Image`. Al reabrir una captura antigua desde `History`, `last_clipboard_seq` se inicializa en `0` para que editar no pise contenido externo hasta que el usuario copie explícitamente.
    *   **Copiar ruta (CLI):** Acción explícita (`CF_UNICODETEXT`, establece `clipboard_mode = Path`). Perfil `windows` entrecomilla rutas con espacios; perfil `wsl` convierte `X:\...` → `/mnt/x/...` escapando espacios con comillas simples (rutas UNC `\\server\share` se preservan entrecomilladas en `windows` y devuelven error/aviso claro en `wsl`).
    *   **Drag-and-drop saliente (`CF_HDROP`):** En el hilo UI STA, tras flush en disco, usa `SHParseDisplayName` → `SHBindToParent` → `IShellFolder::GetUIObjectOf(..., IID_IDataObject)` con liberación `CoTaskMemFree` en guard RAII e `IDropSource` mínimo (`DRAGDROP_S_USEDEFAULTCURSORS`).

### 7. Almacenamiento plano (Rust puro) e historial con tope de 50 capturas

Las rutas internas se resuelven con un único struct `AppPaths` basado en `directories::BaseDirs::new().data_local_dir().join("SnippingToolRust")` (sin subcarpetas extra de `ProjectDirs`):

1.  **Carpeta de salida del usuario** (configurable vía `IFileOpenDialog` desde el tray; por defecto `%USERPROFILE%\Pictures\SnippingToolRust\`): almacena únicamente los PNGs finales (`YYYYMMDD_HHMMSS_mmm.png`, sufijo `_1`/`_2` ante colisiones sub-milisegundo), sin archivos ocultos ni sidecars.
2.  **Almacenamiento interno (`%LOCALAPPDATA%\SnippingToolRust\`)**:
    *   `config.toml` (`schema_version = 1`): `output_dir`, `custom_hotkey` (default `Ctrl+Shift+S`), `private_capture_hotkey` (default `Ctrl+Alt+Shift+S`), `capture_print_screen` (default `false`), `print_screen_backup` (`NotSet | MissingInRegistry | Value(u32)`), `history_limit` (default `50`), `cli_path_format` (`Windows | Wsl`), `redaction_style` (`Solid | Mosaic`), `floating_card_corner` (`BottomRight | BottomLeft | TopRight | TopLeft`, default `BottomRight`), `floating_card_timeout_secs` (default `6`), `[export] max_long_edge_px` (default `None`).
    *   `index.json` (`schema_version = 1`): índice ligero de hasta `history_limit` entradas (default **50**, configurable) escrito atómicamente con `File::sync_all()` + `std::fs::rename()` y reconstruido automáticamente desde `history\*` si falta o está corrupto.
    *   `history\<uuidv7>\`:
        *   `entry.json` (`schema_version = 1`): metadatos (`id`, `created_at_rfc3339`, `exported_path`, `exported_sha256`, `width`, `height`, `has_burned_redactions`) + escena no sensible (`crop_rect`, `annotations`, excluyendo `redactions`).
        *   `base.png`: bitmap base SDR en resolución nativa (con censuras ya quemadas).
        *   `thumb.png`: miniatura (ancho máximo 320 px, sin upscale, generada siempre desde `base.png` saneado).
    *   `logs\app.YYYY-MM-DD.log`: logs rotativos diarios (7 archivos).

**Retención y reconciliación:** Al superar `history_limit` (50 por defecto), se purgan las carpetas más antiguas en `%LOCALAPPDATA%\...\history\` (sin borrar los PNGs personales del usuario salvo acción explícita *Eliminar*). Al abrir una entrada cuyo PNG externo fue borrado, permite re-exportar hacia `exported_path` (con fallback al `output_dir` vigente si el directorio anterior no existe) o quitar la entrada; si el hash del PNG externo difiere de `exported_sha256` (editado externamente), advierte y ofrece exportar como archivo nuevo para no pisar cambios ajenos.

### 8. `Print Screen`, rollback y diagnóstico local

*   **Atajos y rollback:** Uso exclusivo de `RegisterHotKey`. Al activar el reemplazo de `Print Screen` desde el menú del tray, lee `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`, guarda el tri-estado previo en `config.toml`, pide confirmación (`MessageBoxW`), fija el valor en `0` e intenta registrar `VK_SNAPSHOT`. Si `explorer.exe` mantiene tomada la tecla (`ERROR_HOTKEY_ALREADY_REGISTERED`), muestra aviso accionable (abrir `ms-settings:easeofaccess-keyboard` o reiniciar sesión) conservando activo `custom_hotkey`. Al desactivar la opción o invocar `snipping-tool.exe --restore-print-screen`, restaura el estado respaldado (recreando o borrando la clave según `print_screen_backup`).
*   **Logs locales rotativos y diagnóstico:** Cada captura abre un span `tracing` con `capture_id` registrando `monitor_count`, `hdr_active`, `acquire_ms`, `tonemap_ms`, `encode_ms`, `disk_ms`, `clipboard_ms`, `history_load_ms` y cualquier `HRESULT` / `GetLastError()` (incluyendo `GetClipboardOwner` si `OpenClipboard` falla). Un `panic_hook` global guarda backtrace en `logs\crash.log` y libera mutex/hotkeys. El menú del tray incluye «Copiar diagnóstico», generando un bloque saneado sin píxeles, portapapeles ni rutas completas con nombres de usuario.

### 9. Fases de entrega

*   **Fase 0 (PoC autónoma — `poc_gate`):** Binario independiente mínimo previo a expandir el workspace que valida las 3 hipótesis abiertas (`PrivateWorkingSetSize < 25 MB` y 0 recursos GPU tras 5 ciclos, `acquire_ms < 16 ms` caliente / `< 100 ms` total, grafo HDR→SDR de 3 efectos y control `EDIT` efímero sobre Direct2D en DPI mixto).
*   **Fase 1 (Hito 1 — núcleo usable día 1):** Workspace completo, residente tray + `RegisterHotKey` + `--restore-print-screen`, captura DXGI 1.5 multi-monitor/DPI/HDR (área rectangular y pantalla completa), tarjeta flotante `WS_EX_NOACTIVATE`, portapapeles STA (`PNG` + `CF_DIBV5`), guardado atómico y copia de ruta Windows/WSL.
*   **Fase 2 (Hito 2 — editor completo para IA):** Editor Direct2D/DirectWrite con control hijo `EDIT` efímero, flechas, formas, lápiz, resaltador, pasos `1..N`, censura irreversible (`Solid`/`Mosaic`), recorte no destructivo, Undo/Redo, captura privada diferida y `ExportWorker` por fronteras de sesión.
*   **Fase 3 (Hito 3 — paridad final e historial):** Captura de ventana (`DWMWA_EXTENDED_FRAME_BOUNDS`), temporizador (3/5/10 s con `RegisterHotKey(VK_ESCAPE)` temporal), arrastre saliente `CF_HDROP` (`SHBindToParent` + `GetUIObjectOf`) y visor de historial (límite 50) con re-edición de anotaciones no sensibles.

## Alternatives Considered

### Alternative A: Continuar usando Windows 11 Snipping Tool

*   **Pros:** Preinstalada en el sistema, cero mantenimiento propio e integración directa con la tecla `Print Screen`.
*   **Cons:** Arranque lento y congelamientos intermitentes del stack WinUI 3; ausencia de herramienta nativa de texto editable, numeración secuencial de pasos (`1..N`), censura rápida independiente de OCR y copia directa de ruta de archivo para agentes CLI.
*   **Reason for Rejection:** Descartada por no cubrir la latencia requerida ni las primitivas de anotación y entrega necesarias para agentes de IA GUI/CLI.

### Alternative B: Adoptar utilidades existentes (ShareX, Flameshot, Snipaste)

*   **Pros:** Madurez funcional y exportación a disco/portapapeles sin desarrollo propio.
*   **Cons:** Superficie multipropósito con múltiples barras de herramientas y menús de configuración extensos, además de flujos no especializados para entrega dual imagen/ruta WSL y censura destructiva en historial.
*   **Reason for Rejection:** Descartada porque su densidad de controles y complejidad de flujo exceden el objetivo de una herramienta acotada al ciclo captura → anotación → entrega a agentes IA.

### Alternative C: Stack UI basado en Tauri / WebView2

*   **Pros:** Iteración rápida de interfaz con HTML/CSS y edición de texto estándar del navegador.
*   **Cons:** Working set residente en tray de 100–250+ MB al mantener WebView2 activo, o latencia de inicialización de cientos de milisegundos bajo demanda, más sobrecosto para compartir bitmaps de captura en 4K.
*   **Reason for Rejection:** Descartada por incumplir los presupuestos de `<25 MB` RAM en reposo y `<100 ms` de activación.

### Alternative D: Toolkits GUI multiplataforma en Rust (`egui`, `iced`, `slint`)

*   **Pros:** Código UI en Rust puro con menos FFI Win32 y mayor portabilidad teórica.
*   **Cons:** Soporte inmaduro o manual para composición IME nativa de Windows, métricas tipográficas ClearType, ventanas overlay múltiples `PerMonitorV2` y arrastre saliente COM (`DoDragDrop` con `CF_HDROP`), además de incrementar el tamaño del binario.
*   **Reason for Rejection:** Descartada frente a Win32 + Direct2D/DirectWrite + control `EDIT` nativo por las limitaciones de integración con el shell de Windows e IME en un producto exclusivo para Windows 10/11.

### Alternative E: Motor dual (Direct2D en UI + `tiny-skia` y `cosmic-text` en CPU para exportación)

*   **Pros:** Mantiene `crates/render` en Rust puro sin COM/GPU y portable fuera de Windows.
*   **Cons:** Suma ~8–12 MB al binario, introduce riesgo de divergencia visual entre el texto mostrado en pantalla y el PNG exportado, y exige implementar cacheo de *dirty rectangles* en CPU para sostener fluidez en 4K.
*   **Reason for Rejection:** Descartada a favor de Direct2D + DirectWrite unificado para mantener aceleración GPU en 4K y un único motor de layout de texto.

### Alternative F: Backend dual de captura DXGI 1.5 + `Windows.Graphics.Capture` (WGC) en v1

*   **Pros:** Permite capturar el contenido de ventanas parcialmente ocluidas detrás de otras ventanas y sirve como fallback si `DuplicateOutput1` no está disponible.
*   **Cons:** Introduce el stack WinRT y segregación COM MTA; `IsBorderRequired = false` requiere Windows build 20348+ (fallando con `E_NOINTERFACE` en Windows 10 19041–19045); rompe la fidelidad temporal `t=0` al capturar en vivo tras el congelado; y ningún CUJ exige capturar contenido ocluido.
*   **Reason for Rejection:** Descartada en v1 por YAGNI e incompatibilidad de `IsBorderRequired` en Windows 10 19041; se consolida v1 en DXGI 1.5 único recortando ventanas desde el frame congelado mediante `DWMWA_EXTENDED_FRAME_BOUNDS`.

### Alternative G: Dejar soporte HDR y multi-DPI fuera de v1

*   **Pros:** Reduce el esfuerzo inicial de integración con DXGI 1.5, `SDRWhiteLevel` y overlays por monitor.
*   **Cons:** Impide usar la herramienta en entornos multi-monitor con HDR y DPI mixto (capturas con recorte de altas luces y recortes desplazados) y obliga a reescribir la capa gráfica y de coordenadas en una versión posterior.
*   **Reason for Rejection:** Descartada por ser arquitectura fundacional requerida por el entorno objetivo; la complejidad se acota entregando en 3 hitos incrementales tras la compuerta PoC.

### Alternative H: Interceptar `Print Screen` con hook global de teclado (`WH_KEYBOARD_LL`)

*   **Pros:** Intercepta `VK_SNAPSHOT` sin modificar `PrintScreenKeyForSnippingEnabled`.
*   **Cons:** Falla por UIPI cuando el foco está en ventanas elevadas, Windows desengancha silenciosamente el hook ante timeouts (`LowLevelHooksTimeout`) y binarios sin firma con hooks de teclado disparan alertas heurísticas en Defender/EDR.
*   **Reason for Rejection:** Descartada a favor de `RegisterHotKey` exclusivo con gestión asistida y reversible de la clave de usuario.

### Alternative I: Captura vía GDI (`BitBlt`) o wrappers de 8 bits (`xcap` / `screenshots`)

*   **Pros:** Superficie de API mínima.
*   **Cons:** Recorta altas luces (clipping) o desatura colores en monitores HDR al no acceder a buffers `R16G16B16A16_FLOAT` ni consultar `SDRWhiteLevel`.
*   **Reason for Rejection:** Descartada por incompatibilidad técnica con pantallas HDR y topologías mixtas.

### Alternative J: SQLite embebido (`rusqlite`) para el historial de 50 capturas

*   **Pros:** Consultas `O(log N)` y transacciones nativas para miles de registros.
*   **Cons:** Agrega dependencia C (`libsqlite3-sys`), ~700 KB–1 MB de binario, compilación más lenta y migraciones SQL innecesarias para un tope por defecto de 50 capturas.
*   **Reason for Rejection:** Descartada a favor de archivos planos (`entry.json` + `index.json` atómico reconstruible) con límite configurable inicial de 50 capturas.

### Alternative K: Preservar píxeles físicos nativos sin reescalar al cruzar monitores con distinto DPI

*   **Pros:** Evita cualquier pasada de interpolación GPU en capturas cruzadas.
*   **Cons:** Produce saltos bruscos de escala visual y escalones geométricos en la costura cuando una captura abarca monitores con distinto escalado (p. ej. 150% y 100%).
*   **Reason for Rejection:** Descartada a favor de proyectar la selección cruzada en espacio lógico DIP continuo y normalizar segmentos en GPU al DPI del monitor de origen.

### Alternative L: Blur gaussiano no destructivo conservando la imagen original en disco

*   **Pros:** Permite revertir censuras al reabrir desde el historial.
*   **Cons:** Conserva credenciales y API keys en claro dentro de `%LOCALAPPDATA%` y un blur leve sobre texto monoespaciado es parcialmente reversible.
*   **Reason for Rejection:** Descartada por riesgo de exposición de credenciales a favor de censura irreversible quemada en `base.png`, `thumb.png` y el PNG público.

## Risks & Mitigations

| Riesgo / Límite | Categoría | Modo de fallo / Impacto | Mitigación y degradación |
| :--- | :--- | :--- | :--- |
| `explorer.exe` retiene `VK_SNAPSHOT` tras cambiar `PrintScreenKeyForSnippingEnabled = 0` | Compatibilidad OS | `RegisterHotKey(VK_SNAPSHOT)` falla con `ERROR_HOTKEY_ALREADY_REGISTERED (1409)` hasta reiniciar sesión o alternar el ajuste del sistema. | Verificar `RegisterHotKey` tras escribir el Registro; si persiste `1409`, abrir guía a `ms-settings:easeofaccess-keyboard` y mantener operativo `custom_hotkey` sin matar `explorer.exe`. |
| Bloqueo UIPI en `DoDragDrop` hacia terminales o IDEs elevados como Administrador | Seguridad OS | Soltar el archivo arrastrado desde la tarjeta flotante sobre una terminal elevada es ignorado silenciosamente por Windows UIPI. | Documentar el límite y exponer *Copiar ruta* (`CF_UNICODETEXT`, que sí atraviesa UIPI) como botón de 1 clic y atajo primario para agentes CLI. |
| Ventanas protegidas (`WDA_EXCLUDEFROMCAPTURE` / DRM / HDCP) | Seguridad OS | Gestores de contraseñas o contenido protegido aparecen en negro dentro del frame capturado por DXGI. | Comportamiento nativo del SO; no intentar eludirlo y documentarlo como límite esperado. |
| Sesiones RDP o adaptadores virtuales sin Desktop Duplication | Compatibilidad OS | `IDXGIOutput5::DuplicateOutput1` devuelve `DXGI_ERROR_UNSUPPORTED` o `ACCESS_LOST` persistente. | Reintentar 1 reconstrucción del duplicador y mostrar aviso accionable en tray con código `HRESULT` en «Copiar diagnóstico». |
| Pérdida de dispositivo GPU (`DXGI_ERROR_DEVICE_REMOVED` / TDR) durante edición | Estabilidad | Interrumpe el renderizado del canvas o la exportación offscreen en curso. | Mantener `base_image` en RAM (`Arc<RgbaBuffer>`); recrear recursos Direct2D o caer a adaptador de software WARP para completar la exportación sin perder anotaciones. |
| Sincronización automática de OneDrive sobre `%USERPROFILE%\Pictures` | Privacidad | En captura normal, una captura con credenciales visibles puede subirse a la nube antes de abrir el editor para censurar. | Proveer atajo de captura privada diferida y modificador `Shift` en overlay para abrir el editor sin escribir a disco ni portapapeles hasta confirmar censura; permitir elegir una carpeta fuera de OneDrive. |
| Binario sin firma Authenticode en Windows SmartScreen / EDR | Distribución | Avisos de SmartScreen o inspección heurística en equipos corporativos. | Prohibir hooks `WH_KEYBOARD_LL` e inyecciones; usar solo APIs Win32 estándar; planificar firma Authenticode en `Future Improvements` si se distribuye a terceros. |
| RAM pico transitoria en entornos multi-4K HDR | Recursos | Capturar simultáneamente 2–3 monitores 4K en FP16 consume ~120–180 MB transitorios durante la selección. | Ejecutar tone-mapping por monitor y liberar texturas FP16 y `IDXGIOutputDuplication` al confirmar/cancelar el recorte; conservar en RAM solo el recorte SDR final (`Arc<RgbaBuffer>`). |

## Non-Functional Requirements

### Security & Privacy

*   **Irreversibilidad de censura:** Toda `RedactionRegion` se quema de forma irreversible en `base.png`, `thumb.png` y el PNG público al confirmar/persistir; nunca se guarda un bitmap pre-censura en disco y las `redactions` confirmadas se eliminan de la pila `Undo`. Estilo por defecto: bloque sólido opaco (alternativa: mosaico `16×16 px`).
*   **Prevención de fugas en `t=0`:** En captura privada diferida (atajo dedicado o `Shift` en overlay) no se escribe nada en disco ni portapapeles hasta confirmación explícita, y el portapapeles se marca con `CanIncludeInClipboardHistory = 0` y `CanUploadToCloudClipboard = 0`.
*   **Higiene de logs y red:** La aplicación no abre sockets, no realiza conexiones de red ni envía telemetría. Los logs locales (`tracing`) y «Copiar diagnóstico» excluyen píxeles, contenido del portapapeles y nombres de usuario o rutas completas de carpetas personales (registrando solo estados, códigos de error y métricas de latencia).
*   **Superficie OS acotada:** Prohibido usar `WH_KEYBOARD_LL`, inyección de DLLs o modificaciones silenciosas del Registro sin confirmación y respaldo explícito.

### Performance & Latency

*   **Memoria y GPU en reposo:** Objetivo `<25 MB` de working set privado, `0%` de uso de GPU y sin recursos GPU asignados en `Idle` tras expirar el TTL del dispositivo base (liberación inmediata de `DuplicateOutput1`, swapchains y texturas al cerrar overlay/editor). Pico transitorio acotado en captura multi-4K (~120–180 MB) liberado al terminar la selección.
*   **Latencia de captura (presupuestos a validar en `poc_gate`):** Adquisición de frame DXGI en caliente `<16 ms`; tiempo total hotkey → overlay listo `<100 ms` (incluyendo despertar frío); conversión GPU HDR→SDR `<2 ms` por monitor.
*   **Interactividad y exportación:** Edición en 4K sin bloquear el hilo UI durante codificación PNG (`Compression::Fast`) ni escritura en disco (ejecutadas en `ExportWorker`). Apertura del historial (hasta 50 entradas) con objetivo `<10 ms` leyendo `index.json` y thumbnails de hasta 320 px.
*   **Control de tokens de visión (LLM):** Resolución nativa 100% por defecto, con ajuste opcional `[export] max_long_edge_px` en `config.toml` aplicado coherentemente a PNG público y portapapeles (conservando `base.png` nativo).

### Rollout & Rollback

*   **Compatibilidad y distribución:** Windows 10 build 19041 (2004) o superior y Windows 11. Binario nativo portable/per-user sin sandbox AppContainer de MSIX, con control de instancia única (`CreateMutexW`).
*   **Versionado y tolerancia a corrupción:** `config.toml`, `index.json` y `entry.json` declaran `schema_version = 1`. Si `index.json` falta o está corrupto se reconstruye escaneando `history\*`; si `entry.json` tiene esquema incompatible o está dañado se abre `base.png` en modo solo lectura/base sin crash ni sobrescritura.
*   **Rollback de `Print Screen`:** Al desactivar el reemplazo desde el menú del tray o ejecutar `snipping-tool.exe --restore-print-screen`, se restaura el estado original respaldado en `config.toml` (`NotSet | MissingInRegistry | Value(u32)`). Los PNGs de la carpeta del usuario nunca se eliminan automáticamente.

## Additional Resources

*   Documento previo de ideación y análisis de alternativas: [snipping-tool-rust.md](./snipping-tool-rust.md).

## Future Improvements

*   **Firma digital Authenticode / Trusted Signing:** Firmar el binario si se distribuye fuera del entorno local para eliminar avisos de Windows SmartScreen y falsos positivos corporativos.
*   **Ventana gráfica de preferencias y presets LLM:** Añadir UI gráfica para editar atajos por herramienta, paletas y perfiles rápidos de escala/compresión para agentes de IA (complementando `config.toml`).
*   **Instalador per-user y autostart opcional:** Empaquetador Win32 que registre inicio automático y ejecute `--restore-print-screen` en desinstalación.
*   **Soporte opcional de captura de ventanas ocluidas (WGC):** Evaluar `Windows.Graphics.Capture` con detección en runtime de `IGraphicsCaptureSession3::IsBorderRequired` (build 20348+) si el uso real exige capturar ventanas tapadas.


--------------------------------------------------------------------------------

## Detailed Implementation Plan

Todos los entregables viven en un único Cargo Workspace en la raíz del repositorio. La ejecución se particiona en **4 fases incrementales con checkpoints compilables y testeables**, comenzando por la compuerta PoC autónoma (`Fase 0`) antes de construir las capas completas de los Hitos 1, 2 y 3.

### Execution Phases & Checkpoints

| Fase | Objetivo | Archivos creados / actualizados | Checkpoint de verificación |
| :--- | :--- | :--- | :--- |
| **Fase 0 — PoC Gate** | Validar las 3 hipótesis abiertas (`<25 MB` RAM, `<16 ms` DXGI caliente / `<100 ms` frío, grafo HDR→SDR de 3 efectos, `EDIT` efímero en DPI mixto) en un spike mínimo antes de expandir los 5 crates. | `1`–`3`, `33`–`34` (subset mínimo para `poc_gate`), `44` (`poc_gate.rs`) | `cargo run --release --bin poc_gate` verifica `PrivateWorkingSetSize < 25 MB` y 0 dispositivos/swapchains activos tras 5 ciclos + TTL, `acquire_ms < 16 ms`, `tonemap_ms < 2 ms`, hotkey→overlay `< 100 ms` y alineación HDR + IME. |
| **Fase 1 — Hito 1 (Núcleo usable día 1)** | Workspace de 5 crates compilando, tray + `RegisterHotKey` + `--restore-print-screen`, captura DXGI 1.5 HDR/multi-DPI (rectangular + pantalla completa), tarjeta flotante `WS_EX_NOACTIVATE`, portapapeles STA (`PNG` + `CF_DIBV5`), guardado atómico y copia de ruta Windows/WSL. | `1`–`14`, `16`–`21`, `23`–`25`, `27`–`39`, `41` (sin drag), `45` (tests Hito 1) | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, y validación manual CUJ 1 y CUJ 6. |
| **Fase 2 — Hito 2 (Editor completo para IA)** | Editor Direct2D/DirectWrite con control hijo `EDIT` efímero, flechas, formas, lápiz, resaltador, pasos `1..N`, censura `Solid`/`Mosaic` irreversible, crop, Undo/Redo, captura privada diferida (`Shift`/atajo) y exportación en fronteras de sesión. | `7`–`9` (ampliación editor/privacidad), `15`–`17` (escena + censura WARP), `36` (`ExportWorker` fronteras de sesión), `39` (`Shift` diferido), `42` (`editor.rs`), `45` (ampliación privacidad/censura) | `cargo test --workspace` (incluyendo pruebas WARP de censura y composición) + validación manual CUJ 2 y CUJ 3 (inspección de `base.png`, `thumb.png`, PNG público y `Win+V`). |
| **Fase 3 — Hito 3 (Paridad final e historial)** | Captura de ventana (`DWMWA_EXTENDED_FRAME_BOUNDS`), temporizador 3/5/10 s (`RegisterHotKey(VK_ESCAPE)` temporal), arrastre saliente `CF_HDROP` y visor de historial (tope 50) con re-edición de anotaciones no sensibles. | `22` (`window_enum.rs`), `26` (`dragdrop.rs`), `31` (`history.rs` reconciliación completa), `39` (resaltado ventana), `40` (`countdown.rs`), `41` (`DoDragDrop`), `43` (`history_window.rs`) | `cargo test --workspace`, `cargo test -p snip-platform-win -- --ignored --test-threads=1` y validación manual CUJ 4 y CUJ 5 (`history_load_ms < 10 ms`). |

### Target Files to Create/Modify

#### Raíz del repositorio

1.  `Cargo.toml` (Create)
    *   **Type / Scope:** Configuración de Cargo Workspace.
    *   **Proposed Changes:** Declarar `members = ["crates/core", "crates/render", "crates/platform-win", "crates/storage", "crates/app"]`, `resolver = "2"`, perfil `[profile.release]` (`lto = "thin"`, `codegen-units = 1`, `strip = true`) y `[workspace.dependencies]` con versiones y features fijados: `windows = "0.58"`, `tray-icon = "0.19"`, `muda = "0.15"`, `serde = { version = "1.0", features = ["derive"] }`, `serde_json = "1.0"`, `toml = "0.8"`, `png = "0.17"`, `directories = "5.0"`, `tracing = "0.1"`, `tracing-subscriber = { version = "0.3", features = ["env-filter"] }`, `tracing-appender = "0.2"`, `thiserror = "2.0"`, `time = { version = "0.3", features = ["formatting", "parsing", "serde", "local-offset"] }`, `uuid = { version = "1.11", features = ["v7", "serde"] }`, `sha2 = "0.10"`, `winresource = "0.1"`.
2.  `rust-toolchain.toml` (Create)
    *   **Type / Scope:** Configuración de toolchain Rust.
    *   **Proposed Changes:** Estandarizar canal `stable`, target `x86_64-pc-windows-msvc` y componentes `["clippy", "rustfmt"]` para el entorno Windows.
3.  `.gitignore` (Create)
    *   **Type / Scope:** Configuración Git.
    *   **Proposed Changes:** Ignorar `/target`, `*.tmp`, `*.pdb`, logs locales y capturas de prueba.
4.  `README.md` (Create)
    *   **Type / Scope:** Documentación raíz del proyecto.
    *   **Proposed Changes:** Documentar requisitos (Windows 10 build 19041+ / Windows 11, toolchain MSVC), ejecución de `poc_gate`, comandos de build/lint/test (incluyendo tests de portapapeles `--ignored --test-threads=1`), uso de `--restore-print-screen` y enlace relativo al diseño en `./docs/designs/snipping-tool-rust-design.md`.

#### Crate `crates/core` (`snip-core` — dominio puro sin Win32 ni UI)

5.  `crates/core/Cargo.toml` y `crates/core/src/lib.rs` (Create)
    *   **Type / Scope:** Biblioteca de dominio pura.
    *   **Proposed Changes:** Dependencias `serde`, `thiserror`, `time`, `uuid` (cero dependencias `windows` ni UI).
6.  `crates/core/src/geometry.rs` (Create)
    *   **Type / Scope:** Tipos geométricos y proyección lógica multi-DPI.
    *   **Proposed Changes:** Definir newtypes `PhysicalPoint`, `PhysicalRect`, `LogicalPoint`, `LogicalRect`, `DpiScale`, `MonitorId` y `MonitorDescriptor` (rect físico, DPI, `is_hdr`, `sdr_white_level`, `max_luminance`). Implementar `plan_stitch(selection_dip: LogicalRect, ref_dpi: DpiScale, monitors: &[MonitorDescriptor]) -> StitchPlan` proyectando cada segmento lógico a píxeles físicos nativos y calculando el rect destino uniforme en `ref_dpi` (caso 1 monitor: copia física 1:1 sin reescalar).
7.  `crates/core/src/document.rs` (Create)
    *   **Type / Scope:** Modelo de documento, anotaciones y `RgbaBuffer`.
    *   **Proposed Changes:** Definir `CaptureId(Uuid)` (UUIDv7), `AnnotationId(Uuid)`, `ColorRgba8 { r, g, b, a }`, `TextBgStyle { None, Pill(ColorRgba8), Outline(ColorRgba8) }`, `RedactionStyle { Solid(ColorRgba8), Mosaic { block_px: u32 } }` (default `block_px = 16`), `RgbaBuffer { width: u32, height: u32, bytes: Vec<u8> }`, `Document`, `Annotation` (con `id: AnnotationId`), `step_number(AnnotationId) -> Option<u32>` (secuencia `1..N`), y `EntryPayload { schema_version: u32, meta: EntryMeta, crop_rect: Option<PhysicalRect>, annotations: Vec<Annotation> }` excluyendo `redactions`.
8.  `crates/core/src/commands.rs` (Create)
    *   **Type / Scope:** Motor Undo/Redo acotado.
    *   **Proposed Changes:** Definir `MAX_UNDO_STEPS = 100`, enum `EditCommand` (agregar/mover/editar/eliminar `Annotation` o `RedactionRegion`, aplicar/limpiar `CropRect`), `CommandStack` (`apply`, `undo`, `redo`, `clear_redaction_history_on_burn`, `is_dirty`).
9.  `crates/core/src/state.rs` (Create)
    *   **Type / Scope:** Máquina de estados completa y reglas de reentrancia/privacidad.
    *   **Proposed Changes:** Definir `AppState` (`Idle`, `Countdown`, `Capturing`, `FrozenOverlay`, `FloatingCard`, `Editor`, `EditorPrivateDeferred`), bandera modeless `history_open: bool`, `CaptureMode` (`Rect`, `Fullscreen`, `Window`), `CapturePrivacy` (`Standard`, `PrivateDeferred`), `ClipboardMode` (`Image`, `Path`), `ActiveTool`, `StateEvent`, `StateAction` y función pura `transition(state, event) -> (AppState, Vec<StateAction>)` aplicando todas las reglas de §3 (incluyendo `FrozenOverlay -> Countdown` y descarte seguro de `EditorPrivateDeferred` sin publicar).
10. `crates/core/src/ports.rs` (Create)
    *   **Type / Scope:** Contratos de los 3 puertos mockeables y errores de dominio.
    *   **Proposed Changes:** Definir `CoreError` (`TransientIo`, `PermissionDenied`, `ClipboardBusy`, `DeviceLost`, `CaptureUnsupported`, `InvalidSchema`, `InvalidPath`) y firmas concretas de:
        *   `CapturePort`: `topology(&self) -> Vec<MonitorDescriptor>`, `capture_desktop(&mut self) -> Result<DesktopSnapshot, CoreError>`, `stitch_crop(&self, snap: &DesktopSnapshot, plan: &StitchPlan) -> Result<Arc<RgbaBuffer>, CoreError>`.
        *   `ClipboardPort`: `write_image(&mut self, png: &[u8], dibv5: &[u8], opts: ClipboardWriteOpts) -> Result<u32, CoreError>`, `write_image_if_owner(&mut self, expected_seq: u32, png: &[u8], dibv5: &[u8], opts: ClipboardWriteOpts) -> Result<Option<u32>, CoreError>`, `write_text(&mut self, text: &str) -> Result<u32, CoreError>`.
        *   `StoragePort`: `save_public_png(&self, dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, CoreError>`, `save_history_entry(&self, entry: &HistoryWrite) -> Result<(), CoreError>`, `load_history_index(&self) -> Result<Vec<HistorySummary>, CoreError>`, `load_history_entry(&self, id: CaptureId) -> Result<LoadedEntry, CoreError>`, `delete_history_entry(&self, id: CaptureId, delete_public: bool) -> Result<(), CoreError>`.
11. `crates/core/src/path_format.rs` (Create)
    *   **Type / Scope:** Generador de nombres y formateo de rutas CLI.
    *   **Proposed Changes:** `next_capture_filename(timestamp_utc, existing_check) -> String` generando `YYYYMMDD_HHMMSS_mmm.png` con sufijo `_1`/`_2` ante colisiones; `format_cli_path(path, PathProfile::Windows | PathProfile::Wsl) -> Result<String, CoreError>` (comillas automáticas ante espacios en Windows; conversión `X:\...` → `/mnt/x/...` con comillas simples ante espacios en WSL y error claro para rutas UNC en WSL).
12. `crates/core/tests/core_behavior.rs` (Create)
    *   **Type / Scope:** Pruebas unitarias del núcleo.
    *   **Proposed Changes:** Validar `plan_stitch` en 1 monitor (1:1) y 2 monitores (150%+100% asegurando alturas iguales), `CommandStack` con tope `MAX_UNDO_STEPS` y `clear_redaction_history_on_burn`, renumeración `1..N` al borrar/deshacer paso intermedio, matriz completa de `transition()` (reentrancia en `EditorPrivateDeferred`, `FrozenOverlay -> Countdown`, `Capturing`), colisiones `_1`/`_2` y rutas Windows/WSL/UNC con espacios.

#### Crate `crates/render` (`snip-render` — Direct2D + DirectWrite unificado, sin WIC)

13. `crates/render/Cargo.toml` y `crates/render/src/lib.rs` (Create)
    *   **Type / Scope:** Motor de renderizado unificado de vista previa y exportación.
    *   **Proposed Changes:** Dependencias `snip-core`, `png`, `tracing`, `windows` con features exactas: `Win32_Foundation`, `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_Direct2D`, `Win32_Graphics_Direct2D_Common`, `Win32_Graphics_DirectWrite`. Sin WIC.
14. `crates/render/src/device.rs` (Create)
    *   **Type / Scope:** Ciclo de vida D3D11/Direct2D multi-hilo y fallback WARP.
    *   **Proposed Changes:** Crear `ID3D11Device` con `D3D11_CREATE_DEVICE_BGRA_SUPPORT`, habilitar `ID3D11Multithread::SetMultithreadProtected(TRUE)`, `ID2D1Factory1` con `D2D1_FACTORY_TYPE_MULTI_THREADED`, `IDWriteFactory`, un `ID2D1DeviceContext` exclusivo para UI STA y un `ID2D1DeviceContext` offscreen separado para `ExportWorker`. Exponer `teardown()` y `RenderDevice::new_warp()` para recuperación ante `DXGI_ERROR_DEVICE_REMOVED` y pruebas headless.
15. `crates/render/src/scene.rs` (Create)
    *   **Type / Scope:** Composición determinista y layout de texto DirectWrite.
    *   **Proposed Changes:** Definir `RenderMode { Interactive, Export }` y `render_document(ctx, document, mode)` en orden `BaseImage` → `RedactionRegions` → `Annotations` → `CropRect`; construir `IDWriteTextLayout` compartido para métricas de recuadro, hit-testing y renderizado definitivo de texto confirmado desde el control hijo `EDIT`.
16. `crates/render/src/export.rs` (Create)
    *   **Type / Scope:** Censura irreversible, readback offscreen, PNG, `CF_DIBV5` y thumbnails.
    *   **Proposed Changes:** Implementar `burn_redactions(base: &RgbaBuffer, redactions: &[RedactionRegion]) -> RgbaBuffer` (bloque sólido opaco o mosaico promedio por celda de `16×16 px`), rasterización offscreen a `ID2D1Bitmap1` (`D2D1_BITMAP_OPTIONS_CPU_READ`), escalado opcional `max_long_edge_px`, `encode_png(rgba) -> Vec<u8>` (`png::Compression::Fast`), `decode_png(bytes) -> Result<RgbaBuffer, CoreError>`, `encode_dibv5(bgra_straight, w, h) -> Vec<u8>` (`BITMAPV5HEADER` 124 B, `BI_BITFIELDS`, máscaras BGRA, `LCS_sRGB`, bottom-up `bV5Height > 0`, alfa recto/opaco) y `generate_thumbnail(sanitized_base)` (ancho máximo 320 px preservando aspecto, sin upscale).
17. `crates/render/tests/render_warp.rs` (Create)
    *   **Type / Scope:** Pruebas headless sobre adaptador WARP.
    *   **Proposed Changes:** Validar composición determinista `Interactive` vs `Export`, verificar en imagen sintética de alta variación que `burn_redactions()` iguala el color sólido o el promedio uniforme por bloque `16×16 px`, probar `max_long_edge_px`, no-upscale de `thumb.png` para capturas `< 320 px` y round-trip `encode_png`/`decode_png` + cabecera `encode_dibv5`.

#### Crate `crates/platform-win` (`snip-platform-win` — captura DXGI 1.5, HDR→SDR y shell Windows)

18. `crates/platform-win/Cargo.toml` y `crates/platform-win/src/lib.rs` (Create)
    *   **Type / Scope:** Adaptador de integración con Windows 10 (19041+) y Windows 11.
    *   **Proposed Changes:** Dependencias `snip-core`, `tray-icon`, `muda`, `tracing`, `windows` con features exactas: `Win32_Foundation`, `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_Graphics_Direct2D`, `Win32_Graphics_Direct2D_Common`, `Win32_Graphics_Gdi`, `Win32_Graphics_Dwm`, `Win32_UI_HiDpi`, `Win32_Devices_Display`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_System_DataExchange`, `Win32_System_Memory`, `Win32_System_Registry`, `Win32_System_Threading`, `Win32_System_Com`, `Win32_System_Ole`, `Win32_UI_Shell`, `Win32_UI_Shell_Common`, `implement`. Sin features WinRT/WGC.
19. `crates/platform-win/src/topology.rs` (Create)
    *   **Type / Scope:** Caché de monitores, DPI y metadatos HDR.
    *   **Proposed Changes:** Implementar `DisplayTopologyCache`: `EnumDisplayMonitors` (`MONITORINFOEXW::szDevice`), `GetDpiForMonitor`, correlación `IDXGIFactory6::EnumAdapters1` → `EnumOutputs` (`DXGI_OUTPUT_DESC::Monitor == hmonitor`) para `IDXGIOutput6::GetDesc1`, y correlación `GetDisplayConfigBufferSizes` + `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` + `DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME` para consultar `DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`. Invalidado solo en `WM_DISPLAYCHANGE`.
20. `crates/platform-win/src/hdr.rs` (Create)
    *   **Type / Scope:** Grafo Direct2D HDR→SDR por adaptador y costura multi-DPI.
    *   **Proposed Changes:** Sobre el `ID3D11Device` del adaptador dueño (con `D2D1_BUFFER_PRECISION_16BPC_FLOAT`), encadenar `CLSID_D2D1WhiteLevelAdjustment` (`INPUT = 80.0`, `OUTPUT = (sdr_white_level / 1000.0) * 80.0`), `CLSID_D2D1HdrToneMap` (`INPUT_MAX_LUMINANCE`, `OUTPUT_MAX_LUMINANCE = 80.0`, `SDR`) y `CLSID_D2D1ColorManagement` (`G10_NONE_P709` → `G22_NONE_P709`) hacia `B8G8R8A8_UNORM`. Ejecutar `stitch_selection(plan)` aplicando copia 1:1 en 1 monitor o `D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC` en cortes multi-DPI y readback a `Arc<RgbaBuffer>`.
21. `crates/platform-win/src/capture_dxgi.rs` (Create)
    *   **Type / Scope:** Captura DXGI 1.5 por adaptador propietario y gestión de TTL.
    *   **Proposed Changes:** Implementar `CapturePort`: 1 `ID3D11Device` (`D3D11_CREATE_DEVICE_BGRA_SUPPORT`) + `ID2D1Device` por adaptador con TTL de inactividad (30–60 s) antes de teardown total; adquisición `IDXGIOutput5::DuplicateOutput1` con copia inmediata (`CopyResource`), guard RAII para `ReleaseFrame()`, bucle acotado descartando `LastPresentTime == 0 && AccumulatedFrames == 0` / `DXGI_ERROR_WAIT_TIMEOUT` (p. ej. 3 × 50 ms), reconstrucción ante `DXGI_ERROR_ACCESS_LOST` y liberación inmediata de `IDXGIOutputDuplication` al cerrar la captura.
22. `crates/platform-win/src/window_enum.rs` (Create)
    *   **Type / Scope:** Enumeración de ventanas DWM y exclusión de captura (Hito 3).
    *   **Proposed Changes:** `enumerate_capturable_windows()` filtrando `IsWindowVisible`, `!IsIconic`, `DWMWA_CLOAKED == 0`, bounds > 0, PID propio y clases `Progman`/`WorkerW`/`Shell_TrayWnd`; límites reales vía `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`; helper `exclude_from_capture(hwnd)` (`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`).
23. `crates/platform-win/src/hotkeys.rs` (Create)
    *   **Type / Scope:** `RegisterHotKey` y respaldo/restauración reversible de `Print Screen`.
    *   **Proposed Changes:** Envoltorio exclusivo sobre `RegisterHotKey` / `UnregisterHotKey` (incluyendo registro temporal de `VK_ESCAPE` para `Countdown`), manejo de `ERROR_HOTKEY_ALREADY_REGISTERED (1409)`, y helpers `read_print_screen_state()`, `disable_native_print_screen()` y `restore_native_print_screen(backup)` sobre `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`.
24. `crates/platform-win/src/tray.rs` (Create)
    *   **Type / Scope:** Bandeja del sistema, instancia única, `IFileOpenDialog` y avisos.
    *   **Proposed Changes:** Guard `CreateMutexW("Local\\SnippingToolRust_SingleInstance")`, registro de ícono (`tray-icon`, dejando que maneje `TaskbarCreated` internamente sin duplicación) y menú nativo (`muda`: Capturar, Captura privada, Temporizador 3/5/10 s, Historial, Carpeta de capturas → `IFileOpenDialog(FOS_PICKFOLDERS)`, Reemplazar Print Screen, Formato ruta Windows/WSL, Censura Sólido/Mosaico, Abrir `config.toml`, Copiar diagnóstico, Salir), además de helper `pick_folder(owner_hwnd)` (`IFileOpenDialog`) y confirmación `MessageBoxW`.
25. `crates/platform-win/src/clipboard.rs` (Create)
    *   **Type / Scope:** Escritor atómico Win32 Clipboard ejecutado exclusivamente en el hilo UI STA.
    *   **Proposed Changes:** Implementar `ClipboardPort`: `OpenClipboard(owner_hwnd)` con reintentos acotados, chequeo de `GetClipboardSequenceNumber()` **dentro** del lock, `EmptyClipboard`, publicación conjunta `"PNG"` + `CF_DIBV5` (sin `CF_HDROP`), soporte opcional de `CanIncludeInClipboardHistory = DWORD(0)` y `CanUploadToCloudClipboard = DWORD(0)`, `CF_UNICODETEXT` para rutas y registro de `GetClipboardOwner` en caso de fallo persistente.
26. `crates/platform-win/src/dragdrop.rs` (Create)
    *   **Type / Scope:** Drag-and-drop saliente OLE (`CF_HDROP`, Hito 3).
    *   **Proposed Changes:** Guard RAII `OleGuard` (`OleInitialize`/`OleUninitialize`) invocado desde el hilo UI STA; `start_file_drag(path)` mediante `SHParseDisplayName` → `SHBindToParent` → `IShellFolder::GetUIObjectOf(..., IID_IDataObject)` + `CoTaskMemFree` RAII + `#[windows::core::implement(IDropSource)]` (`GiveFeedback -> DRAGDROP_S_USEDEFAULTCURSORS`) y `DoDragDrop`.
27. `crates/platform-win/tests/win_integration.rs` (Create)
    *   **Type / Scope:** Pruebas de integración en Windows (incluyendo pruebas WARP de `hdr.rs`).
    *   **Proposed Changes:** Validar `DisplayTopologyCache` real, prueba WARP de `hdr.rs` con entradas scRGB crecientes (`0.0`, `1.0`, `4.0`, `10.0`) comprobando luminancia SDR monotónica sin saturación uniforme y costura multi-DPI, lógica de respaldo/restauración en subclave temporal `HKCU`, y prueba `#[ignore]` serializada con `Mutex<()>` para round-trip de portapapeles (`PNG` + `CF_DIBV5` + `GetClipboardSequenceNumber`).

#### Crate `crates/storage` (`snip-storage` — Rust puro, 0 `windows`, 0 `unsafe`)

28. `crates/storage/Cargo.toml` y `crates/storage/src/lib.rs` (Create)
    *   **Type / Scope:** Persistencia y rutas `AppPaths`.
    *   **Proposed Changes:** Dependencias exclusivamente Rust puro: `snip-core`, `serde`, `serde_json`, `toml`, `directories`, `sha2`, `tracing`. Exponer `AppPaths` usando `directories::BaseDirs::new().data_local_dir().join("SnippingToolRust")`.
29. `crates/storage/src/atomic.rs` (Create)
    *   **Type / Scope:** Escritura atómica resistente a bloqueos en Rust puro.
    *   **Proposed Changes:** `atomic_write_bytes(target_path, bytes)` creando `<target>.tmp` en el mismo directorio, ejecutando `File::sync_all()` y promoviendo con `std::fs::rename()` con reintentos acotados ante `raw_os_error() == Some(32 | 5)` (`ERROR_SHARING_VIOLATION` / `ERROR_ACCESS_DENIED`).
30. `crates/storage/src/config.rs` (Create)
    *   **Type / Scope:** Configuración versionada (`config.toml`).
    *   **Proposed Changes:** Struct `AppConfig` (`schema_version = 1`, `output_dir`, `custom_hotkey`, `private_capture_hotkey`, `capture_print_screen`, `print_screen_backup`, `history_limit = 50`, `cli_path_format`, `redaction_style`, `floating_card_corner`, `floating_card_timeout_secs`, `[export] max_long_edge_px`), carga con defaults seguros y validación de permisos de escritura de `output_dir`.
31. `crates/storage/src/history.rs` (Create)
    *   **Type / Scope:** Historial plano con tope de 50 capturas.
    *   **Proposed Changes:** Implementar `StoragePort`: escritura atómica de PNG público + `sha256`, mantenimiento de `index.json` (`schema_version = 1`) y `history\<uuidv7>\{entry.json, base.png, thumb.png}`, reconstrucción `rebuild_index()` ante `index.json` ausente/corrupto, purga FIFO al superar `history_limit` (50 por defecto) sin tocar PNGs del usuario, detección perezosa de PNG externo borrado o modificado (`exported_sha256`) y degradación a apertura solo-`base.png` si `entry.json` es incompatible.
32. `crates/storage/tests/storage_tests.rs` (Create)
    *   **Type / Scope:** Pruebas unitarias de persistencia en directorios temporales (`std::env::temp_dir()` con guard RAII).
    *   **Proposed Changes:** Validar escritura atómica, reconstrucción tras corromper `index.json`, purga exacta al insertar la captura 51, detección de PNG borrado y modificado externamente, degradación ante `entry.json` incompatible y manejo de error ante `output_dir` sin permisos.

#### Crate `crates/app` (`snip-app` — binario final, coordinador, ventanas Win32 y PoC)

33. `crates/app/Cargo.toml` y `crates/app/build.rs` (Create)
    *   **Type / Scope:** Definición de binarios `snipping-tool` y `poc_gate` y recursos embebidos.
    *   **Proposed Changes:** Dependencias `snip-core`, `snip-render`, `snip-platform-win`, `snip-storage`, `tracing`, `tracing-subscriber`, `tracing-appender`, `windows` acotada a UI Win32 (`Win32_Foundation`, `Win32_UI_WindowsAndMessaging`, `Win32_UI_Controls`, `Win32_Graphics_Gdi`, `Win32_Graphics_Dwm`) y `[target.'cfg(windows)'.build-dependencies] winresource`. `build.rs` embebe `app.manifest` y genera/embebe `tray.ico` (`16/24/32/48` RGBA) en `OUT_DIR`.
34. `crates/app/app.manifest` (Create)
    *   **Type / Scope:** Manifiesto Win32.
    *   **Proposed Changes:** Declarar `<dpiAwareness>PerMonitorV2</dpiAwareness>` y compatibilidad Windows 10/11.
35. `crates/app/src/main.rs` (Create)
    *   **Type / Scope:** Punto de entrada STA (`windows_subsystem = "windows"` en release), CLI rollback y logs.
    *   **Proposed Changes:** Declarar `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`; procesar flag CLI `--restore-print-screen` antes del loop; adquirir mutex de instancia única vía `snip-platform-win`; inicializar `RollingFileAppender::builder().filename_prefix("app").filename_suffix("log").max_log_files(7)` en `AppPaths::logs_dir()` reteniendo `WorkerGuard`; registrar `panic_hook` (`crash.log` + limpieza); adquirir `OleGuard` (STA); crear `HWND_MESSAGE` para mensajes `WM_APP + N` y lanzar `AppCoordinator`.
36. `crates/app/src/coordinator.rs` (Create)
    *   **Type / Scope:** Orquestador principal y `ExportCoordinator`.
    *   **Proposed Changes:** Despachar eventos entre tray/hotkeys/ventanas y `snip-core::state::transition`, manejar `CaptureWorker`, `ExportWorker` (`revision_id` monotónico, *latest-wins*, publicación en fronteras de sesión, pausa con censuras sin confirmar, flush prioritario antes de *Copiar ruta*/`DoDragDrop`/cierre), ejecutar escrituras de portapapeles únicamente en hilo STA despertado vía `HWND_MESSAGE` + `WM_APP`, rastrear `clipboard_mode` y `last_clipboard_seq`, y manejar fallos independientes de disco o portapapeles.
37. `crates/app/src/diagnostics.rs` (Create)
    *   **Type / Scope:** Generador de reporte saneado «Copiar diagnóstico».
    *   **Proposed Changes:** Compilar resumen con versión, build de Windows, tabla de monitores (rect, DPI, HDR, `SDRWhiteLevel`), estado de `PrintScreenKeyForSnippingEnabled`, elevación UAC y últimos errores de log excluyendo rutas de usuario y contenido de capturas.
38. `crates/app/src/ui/mod.rs` (Create)
    *   **Type / Scope:** Tokens visuales, helpers Win32 y superficies Direct2D.
    *   **Proposed Changes:** Paleta oscura translúcida, métricas escaladas por DPI de ventana, bordes redondeados vía `DWMWA_WINDOW_CORNER_PREFERENCE` en Win11 (descartando silenciosamente `E_INVALIDARG` en Win10 para esquinas rectas estándar), `CreateSwapChainForHwnd` para Overlay/Editor/History y `WS_EX_LAYERED` / DirectComposition para `FloatingCard`/`Countdown`.
39. `crates/app/src/ui/overlay.rs` (Create)
    *   **Type / Scope:** Overlay de selección por monitor (Hitos 1 y 3).
    *   **Proposed Changes:** Un `HWND` borderless por `HMONITOR` mostrando el frame SDR congelado en Direct2D, selección rectangular proyectada en DIPs continuos, soporte de modificador `Shift` al soltar para entrar directo a `EditorPrivateDeferred`, barra superior compacta (Rectángulo / Ventana / Pantalla completa / Temporizador) y resaltado de ventana bajo cursor mediante `window_enum.rs`.
40. `crates/app/src/ui/countdown.rs` (Create)
    *   **Type / Scope:** Temporizador previo al congelado (Hito 3).
    *   **Proposed Changes:** Ventana con estilos `WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST` y exclusión de captura mediante `exclude_from_capture(hwnd)` (delegada a `snip-platform-win`), mostrando cuenta regresiva 3/5/10 s cancelable mediante registro temporal de `RegisterHotKey(VK_ESCAPE)`.
41. `crates/app/src/ui/floating_card.rs` (Create)
    *   **Type / Scope:** Tarjeta flotante post-captura (Hitos 1 y 3).
    *   **Proposed Changes:** Ventana `WS_EX_NOACTIVATE` en `config.floating_card_corner` con miniatura, indicador breve ("Imagen copiada" / "Ruta copiada" / aviso de error de carpeta con botón re-elegir), botones de 1 clic (*Anotar*, *Copiar ruta*, *Eliminar*), auto-ocultado (`floating_card_timeout_secs`) pausado en hover y disparo de `dragdrop::start_file_drag` al arrastrar.
42. `crates/app/src/ui/editor.rs` (Create)
    *   **Type / Scope:** Editor vectorial Direct2D/DirectWrite + control `EDIT` nativo (Hito 2).
    *   **Proposed Changes:** Barra de herramientas (Texto, Flecha, Rectángulo, Elipse, Línea, Lápiz, Resaltador, Pasos `1..N`, Censura Sólido/Mosaico, Recorte, Undo/Redo, Copiar imagen, Copiar ruta, Confirmar en modo privado), tabla fija de atajos de una tecla (`T`, `A`, `R`, `O`, `L`, `P`, `H`, `N`, `B`, `C`), creación efímera de control hijo Win32 `EDIT`/`RichEdit` al editar texto (con precedencia total de teclado/IME sobre atajos globales) y renderizado final con `IDWriteTextLayout`.
43. `crates/app/src/ui/history_window.rs` (Create)
    *   **Type / Scope:** Visor de historial (Hito 3).
    *   **Proposed Changes:** Grilla virtualizada que decodifica únicamente `thumb.png` para hasta `history_limit` entradas (default 50), registrando `history_load_ms` en `tracing`, con acciones de re-copiar imagen, copiar ruta, eliminar (con opción de borrar PNG público), abrir en editor para re-editar anotaciones no sensibles y recuperación ante PNG externo borrado/modificado.
44. `crates/app/src/bin/poc_gate.rs` (Create)
    *   **Type / Scope:** Spike autónomo de compuerta PoC (Fase 0, subsistema consola).
    *   **Proposed Changes:** Binario de consola que valida tray + `RegisterHotKey` + captura DXGI 1.5 HDR→SDR + overlay por monitor + control hijo `EDIT` sobre Direct2D en DPI mixto, ejecutando 5 ciclos completos de captura + `teardown()` y reportando `PrivateWorkingSetSize`, conteo de dispositivos/swapchains activos, `acquire_ms`, `tonemap_ms` y tiempo hotkey→overlay.
45. `crates/app/tests/coordinator_tests.rs` (Create)
    *   **Type / Scope:** Pruebas unitarias de orquestación con puertos mockeados.
    *   **Proposed Changes:** Validar publicación en fronteras de sesión (`WA_INACTIVE`, `Ctrl+C`, *Copiar ruta*, cierre), pausa de auto-exportación con censuras sin confirmar, descarte seguro de `EditorPrivateDeferred`, respeto de `clipboard_mode` y `last_clipboard_seq`, degradación independiente ante fallo de `StoragePort` o `ClipboardPort`, y ausencia de datos sensibles/rutas de usuario en `diagnostics.rs`.

### Verification Plan

*   **Compilation/Build:**
    *   `cargo build --workspace`
    *   `cargo build --workspace --release`
*   **Static Analysis & Linting:**
    *   `cargo fmt --all -- --check`
    *   `cargo clippy --workspace --all-targets -- -D warnings`
*   **Unit & Automated Integration Tests:**
    *   `cargo test --workspace` (pruebas puras de `snip-core`, pruebas de persistencia atómica/reconstrucción/cuota 50/hashes en `snip-storage`, pruebas deterministas WARP de censura sólida/mosaico, `encode_dibv5` y `thumb.png` en `snip-render`, pruebas WARP de monotonicidad HDR→SDR y costura multi-DPI en `snip-platform-win`, y pruebas de orquestación/privacidad en `snip-app`).
    *   `cargo test -p snip-platform-win -- --ignored --test-threads=1` (pruebas dedicadas del portapapeles real de Windows serializadas con `Mutex<()>`).
*   **Fase 0 PoC & Hardware E2E Verification (Windows 10 build 19041+ y Windows 11, multi-monitor HDR + DPI mixto):**
    *   **Compuerta PoC (`cargo run --release --bin poc_gate`):** Verificar `PrivateWorkingSetSize < 25 MB` y 0 dispositivos/swapchains activos tras 5 ciclos + TTL, `acquire_ms < 16 ms` (caliente), `tonemap_ms < 2 ms`, hotkey→overlay `< 100 ms` y alineación del control `EDIT` efímero sobre Direct2D.
    *   **Validación end-to-end de CUJ 1–6:**
        1. Pegado `Ctrl+V` en navegador/IDE sin pérdida de foco desde `FloatingCard` (CUJ 1).
        2. Anotación con texto multilínea con acentos/IME, flechas y pasos `1, 2, 3`, copia de ruta Windows y WSL con flush prioritario y lectura inmediata desde agente CLI; comprobar en `Win+V` que la edición no genera entradas intermedias (CUJ 2).
        3. Captura privada diferida (atajo y `Shift` en overlay) + censura sólida/mosaico: (a) comprobar en `base.png`, `thumb.png` y el PNG público que ningún píxel original de la credencial persiste en disco, y (b) abrir `Win+V` verificando ausencia de entradas sin censurar previas o posteriores a la confirmación (CUJ 3).
        4. Recorte sobre monitor 4K HDR al 150%, recorte cruzado 150%+100% continuo en DIPs, captura de menú desplegable con temporizador 3 s cancelable con `Esc` y captura de ventana sin márgenes DWM invisibles (CUJ 4).
        5. Apertura del historial con 50 entradas verificando `history_load_ms < 10 ms`, purga FIFO al entrar la captura 51, re-edición de texto sin revertir censura quemada y recuperación tras borrar o modificar un PNG externamente (CUJ 5).
        6. Activación, desactivación y ejecución de `snipping-tool.exe --restore-print-screen` restaurando `PrintScreenKeyForSnippingEnabled`, fallo simulado de carpeta sin permisos con portapapeles intacto, reinicio de `explorer.exe` conservando ícono en tray y verificación del reporte «Copiar diagnóstico» sin rutas personales (CUJ 6).

--------------------------------------------------------------------------------

*Drafted with EGM*