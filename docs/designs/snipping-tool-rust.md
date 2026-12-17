# Reemplazo de Windows Snipping Tool en Rust para Flujos con Agentes de IA

* **Author:** Guillermo Basombrío
* **Date:** 2026-12-16

## Overview

Herramienta nativa de captura y anotación de pantalla para Windows 10 (build 19041+) y Windows 11 escrita en Rust, diseñada como reemplazo liviano de Windows Snipping Tool para desarrolladores que capturan pantallas, agregan indicaciones visuales precisas y las entregan de inmediato a agentes de IA (chats GUI vía portapapeles y agentes CLI/terminal vía ruta de archivo o arrastre).

La aplicación corre como proceso residente mínimo en la bandeja del sistema (<15–25 MB de RAM en reposo, 0% GPU), se activa con `Print Screen` o un atajo global configurable mediante `RegisterHotKey`, soporta múltiples monitores con escalado DPI mixto (`PerMonitorV2`) y pantallas HDR (conversión HDR→SDR por monitor), y utiliza una interfaz minimalista inspirada en CleanShot. Al completar una captura, muestra una tarjeta flotante sin robo de foco (`WS_EX_NOACTIVATE`) para pegar de inmediato o abrir el editor con texto editable, flechas, formas, lápiz, resaltador, numeración de pasos (`1, 2, 3...`), censura destructiva de secretos, recorte (crop), Undo/Redo e historial.

## Analysis

### Estado de revisores Goldfish (Mode: BRAINSTORM)

| Revisor | Lente | Estado |
| :--- | :--- | :--- |
| `egm-design` | Arquitectura, recursos, economía de tokens y seguridad | `completed` |
| `egm-codebase-details` | APIs Windows/Rust, crates reales y observabilidad | `completed` |
| `egm-zoom-out` | Arquitecto escéptico, YAGNI y recorte de MVP | `completed` |
| `egm-comprehension` | Comprensión, UX y ergonomía del flujo | `completed` |
| `egm-implementation-readiness` | Decisiones bloqueantes, compatibilidad y rollback | `completed` |
| `egm-structural` | Límites modulares y deuda técnica a 2 años | `completed` |
| `egm-inventive-catalyst` | Contradicciones técnicas (TRIZ) e Ideal Final Result | `completed` |

---

### Contradicciones técnicas resueltas (TRIZ y decisiones cerradas)

#### 1. Censura de secretos vs. historial re-editable y auto-guardado inmediato (Resuelta)
* **Contradicción:** Persistir la imagen original intacta junto con capas vectoriales para re-editar en el historial expone API keys y secretos en claro en disco (y en `Win+V` o carpetas sincronizadas si se escribe antes de censurar). Además, un blur gaussiano leve sobre texto monoespaciado es parcialmente reversible.
* **Resolución adoptada (`Segmentation` + `Beforehand Cushioning`):**
  * Durante la sesión activa del editor en RAM, las regiones de censura son editables (mover, redimensionar, Undo/Redo).
  * Al persistir a disco e historial, las zonas censuradas se **queman destructivamente** sobre la imagen base; solo las anotaciones no sensibles (texto, flechas, formas, números, crop) se persisten como metadatos vectoriales re-editables sobre la base ya saneada.
  * El modo por defecto de censura para credenciales es bloque sólido opaco o mosaico grueso irreversible.
  * Separación estricta de almacenamiento: la carpeta de salida elegida por el usuario contiene únicamente PNGs finales limpios; la configuración, índice del historial, thumbnails y escenas vectoriales viven en `%LOCALAPPDATA%` con `schema_version` y política de retención configurable.
  * Se contempla un atajo/modo de captura diferida ("privada") que posterga la escritura en disco y portapapeles hasta confirmar la censura.
* **Trade-off aceptado:** Al reabrir una captura censurada desde el historial, las anotaciones siguen siendo editables pero las zonas censuradas ya no pueden deshacerse ni moverse.

#### 2. Auto-guardado + portapapeles actualizado al editar vs. fluidez 4K, spam de `Win+V` y consistencia CLI (Resuelta)
* **Contradicción:** Codificar PNGs 4K (~33 MB RGBA crudo, 100–400 ms en CPU) y llamar `OpenClipboard` en cada trazo bloquea la UI, inunda `Win+V` (tope 25 ítems), sufre bloqueos `ERROR_ACCESS_DENIED`, pisa contenido externo copiado por el usuario y expone archivos truncados o `ERROR_SHARING_VIOLATION` a agentes CLI.
* **Resolución adoptada (`Inversion` + `Segmentation` + `Dynamics`):**
  * Escena vectorial en RAM (`BaseImage` inmutable + `CropRect` + lista de `Annotation` + pila de `Command` para Undo/Redo) renderizada en GPU.
  * `ExportCoordinator` asíncrono y cancelable con `revision_id` monotónico y debounce al finalizar cada gesto (soltar trazo o confirmar texto, ~300–500 ms).
  * Escritura estrictamente atómica en disco (`.tmp` en el mismo volumen + `MoveFileExW` con `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` y reintento breve ante locks de antivirus/CLI), con *flush* prioritario antes de "Copiar ruta" o iniciar drag-and-drop.
  * Escritor Win32 directo de portapapeles con reintentos acotados publicando atómicamente `PNG` registrado + `CF_DIBV5` (sin `CF_HDROP`) y chequeo de `GetClipboardSequenceNumber` para no pisar contenido copiado en otra aplicación.
  * Separación explícita entre "Copiar imagen" y "Copiar ruta" (`CF_UNICODETEXT`, nombres deterministas sin espacios, formato configurable entre ruta Windows nativa y ruta WSL `/mnt/...`).

#### 3. Estética tipo CleanShot + texto editable nativo + arranque inmediato vs. RAM mínima en tray (Resuelta)
* **Contradicción:** WebView2/Tauri consume 100–250+ MB en reposo y penaliza cold-start; toolkits Rust multiplataforma (`egui`, `iced`, `slint`) tienen fricción real en Windows para edición de texto con IME/ClearType, ventanas multi-monitor por DPI y drag-and-drop saliente COM (`CF_HDROP`).
* **Resolución adoptada (`Segmentation` + `Cheap Dispensables` + `Preliminary Action`):**
  * Proceso residente en tray en Win32 puro (<15–25 MB RAM idle, 0% GPU) gestionando tray (`tray-icon` + recuperación ante `TaskbarCreated`), hotkeys, instancia única (`CreateMutexW`) e índice ligero.
  * Congelación del frame del escritorio en GPU en <16 ms al disparar el atajo, *antes* de mostrar el overlay.
  * Instanciación de overlay/editor bajo demanda con liberación completa de swapchains y texturas full-res al cerrar.
  * Candidato primario a validar en PoC inicial: **Win32 + Direct2D + DirectWrite** (binario compacto, texto nativo con IME/ClearType, efectos GPU `D2D1HdrToneMap` y `D2D1GaussianBlur`, y drag-and-drop reutilizando `SHParseDisplayName`/`SHCreateDataObject` + `IDropSource` mínimo en hilo STA `OleInitialize` aislado de llamadas WinRT MTA).

#### 4. Captura multi-monitor con HDR + DPI mixto en Windows 10 y Windows 11 (Resuelta)
* **Contradicción:** GDI (`BitBlt`) y DXGI 8-bit queman o lavan capturas HDR; un único `HWND` virtual falla con DPI mixto; `GetWindowRect` incluye bordes invisibles DWM; WGC en builds de Windows 10 previos a 2004 no permite ocultar el borde amarillo; y laptops con GPU híbrida (Optimus) fallan si DXGI usa el adaptador incorrecto.
* **Resolución adoptada (`Extraction` + `Preliminary Action` + `Blessing in Disguise`):**
  * Mantener soporte multi-monitor + DPI mixto + HDR desde el **Hito 1** (arquitectura fundacional, no parcheable después sin reescritura).
  * Versión mínima soportada: **Windows 10 2004 (build 19041) y Windows 11**.
  * Manifiesto `PerMonitorV2`, **un overlay borderless por `HMONITOR`** en píxeles físicos (`PhysicalRect` vs. `LogicalRect` tipados sin conversión implícita).
  * Captura GPU por adaptador propietario vía **DXGI 1.5 (`IDXGIOutput5::DuplicateOutput1`)** en `R16G16B16A16_FLOAT` / `B8G8R8A8_UNORM` con fallback a WGC; mapa de monitores y `DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL` pre-cacheados (refrescados en `WM_DISPLAYCHANGE`); tone-mapping HDR→SDR en GPU (<2 ms); reconstrucción automática ante `DXGI_ERROR_ACCESS_LOST`.
  * En captura de ventana: filtrar `DWMWA_CLOAKED != 0`, usar `DWMWA_EXTENDED_FRAME_BOUNDS` y excluir ventanas propias con `WDA_EXCLUDEFROMCAPTURE`.

#### 5. Intercepción de `Print Screen`, UIPI y alertas AV/EDR (Resuelta)
* **Contradicción:** Windows 11 enlaza `VK_SNAPSHOT` a Snipping Tool (`PrintScreenKeyForSnippingEnabled = 1`); usar `WH_KEYBOARD_LL` sufre bloqueos por UIPI en ventanas elevadas, timeouts silenciosos y falsos positivos de keylogger en Defender/EDR.
* **Resolución adoptada:** Usar **`RegisterHotKey` como único mecanismo de atajos** (sin `WH_KEYBOARD_LL`), detectando al iniciar el estado de `PrintScreenKeyForSnippingEnabled` y ofreciendo desactivación asistida y reversible con respaldo y restauración garantizada al desactivar la opción o desinstalar, más atajo global alternativo configurable.

#### 6. Flujo "capturo y pego ya" vs. editor abierto que roba foco (Resuelta)
* **Contradicción:** Abrir siempre el editor con foco entorpece las capturas rápidas destinadas a `Ctrl+V` inmediato.
* **Resolución adoptada (`Inversion` + `Segmentation`):** Interfaz progresiva en dos etapas estilo CleanShot: tras capturar, la imagen ya está en portapapeles y guardada atómicamente, y aparece una **tarjeta flotante sin robo de foco** (`WS_EX_NOACTIVATE`) con acciones de 1 clic (*Anotar*, *Copiar ruta*, *Eliminar*) y arrastre directo (`CF_HDROP`).

---

### Arquitectura modular, observabilidad y entrega incremental

* **Cargo Workspace acíclico desde el día 1:**
  * `crates/core`: sin Win32 ni UI; tipos `PhysicalRect`/`LogicalRect`, documento no destructivo, herramientas, comandos Undo/Redo y traits de puertos.
  * `crates/render`: composición determinista compartida entre preview y export (orden fijo: `BaseImage` → censura destructiva → primitivas vectoriales → `Crop`).
  * `crates/platform-win`: único crate con `windows` (DXGI/WGC, HDR→SDR, DPI/DWM, `RegisterHotKey`, portapapeles atómico, tray + `TaskbarCreated`, COM STA para `DoDragDrop`).
  * `crates/storage`: configuración versionada (`schema_version`), escritura atómica de PNGs limpios en carpeta de usuario, índice de historial/thumbnails en `%LOCALAPPDATA%` y retención por cuota.
  * `crates/app`: `AppCoordinator`, máquina de estados de captura, tarjeta flotante, overlay y editor.
* **Observabilidad local obligatoria:** `tracing` + `tracing-appender` rotativo en `%LOCALAPPDATA%\<app>\logs\` (sin loggear píxeles ni contenido del portapapeles), spans por `capture_id` con métricas (`acquire_ms`, `tonemap_ms`, `encode_ms`, `disk_ms`, `clipboard_ms`) y `HRESULT` de fallos, panic hook con limpieza de recursos y botón "Copiar diagnóstico" en el tray.
* **Economía de tokens de visión:** evaluar como ajuste configurable opcional compresión rápida PNG y tope de resolución para pantallas 4K HiDPI cuando el destino son agentes LLM.

---

### Ideal Final Result (IFR)

El residente permanece en el tray con <15–25 MB de RAM y 0% GPU. Al pulsar `Print Screen`, todas las pantallas (HDR y DPI mixto) se congelan en <16 ms en su frame exacto; al soltar la selección, la captura SDR fiel queda en el portapapeles y guardada atómicamente en disco con nombre limpio, mientras una tarjeta flotante sin robo de foco permite pegar de inmediato en un chat IA, copiar la ruta Windows/WSL con 1 clic, arrastrar el archivo a una terminal o expandir el editor donde texto, flechas, numeración y censura irreversible actualizan ambos destinos sin trabar el canvas ni filtrar secretos.

## Goals vs. Non-Goals

* **In-Scope Goals:**
  * Binario nativo en Rust para Windows 10 (build 19041+) y Windows 11, residente liviano en tray (<25 MB RAM idle, instancia única).
  * Activación por `Print Screen` vía `RegisterHotKey` (con manejo asistido y reversible de `PrintScreenKeyForSnippingEnabled`) + atajo global configurable.
  * Captura multi-monitor, escalado DPI mixto (`PerMonitorV2`, un overlay por monitor) y conversión HDR→SDR en GPU por monitor.
  * Modos de captura: área rectangular, ventana (`DWMWA_EXTENDED_FRAME_BOUNDS`), pantalla completa y temporizador (3s / 5s / 10s previo al congelado).
  * Flujo orientado a agentes IA: tarjeta flotante sin robo de foco estilo CleanShot, portapapeles atómico (`PNG` + `CF_DIBV5`), guardado automático atómico en carpeta configurable, copia rápida de ruta (formato Windows y WSL) y arrastre saliente (`CF_HDROP`).
  * Editor minimalista completo: texto editable (IME/ClearType), flechas, formas (rectángulo, elipse, línea), lápiz, resaltador, recorte no destructivo (crop), Undo/Redo por comandos, numeración de pasos (`1, 2, 3...`) y censura destructiva rápida (bloque opaco / mosaico grueso).
  * Historial de capturas previas con thumbnails y re-edición de anotaciones no sensibles, respaldado por índice versionado y cuota de retención en `%LOCALAPPDATA%`.
  * Observabilidad local (logs rotativos con latencias y acción "Copiar diagnóstico" en tray) y degradación independiente ante errores de disco o portapapeles.

* **Out-of-Scope Non-Goals:**
  * Grabación de video de pantalla y exportación a GIF.
  * OCR, extracción de texto, copiado como tabla o redacción automática basada en OCR.
  * Selector de color (cuentagotas).
  * Recorte a mano alzada (lazo libre), regla/transportador, emojis, lector QR, búsqueda visual (Bing) y encuadre automático con IA.
  * Hooks globales de teclado de bajo nivel (`WH_KEYBOARD_LL`).
  * Soporte para Windows 10 anterior al build 19041 (2004), macOS o Linux.
  * Sincronización en la nube o cuentas de usuario.

## Alternatives Weighed

* **Windows 11 Snipping Tool:** Rechazada por el autor por arranque y respuesta lentos, congelamientos intermitentes y falta de herramientas de texto, numeración de pasos y censura rápida para flujos con agentes de IA.
* **ShareX, Flameshot y Snipaste:** Rechazadas por el autor por estética visual poco cuidada y complejidad excesiva en la interfaz y configuración.
* **Dejar captura HDR y multi-DPI fuera del alcance inicial (v1):** Rechazada tras revisión técnica (`egm-design`, `egm-codebase-details`, `egm-structural`) y confirmada por el autor; el entorno diario del autor usa múltiples monitores, DPI mixto y HDR, y diferir esa base gráfica impediría usar v1 en su escritorio y obligaría a reescribir captura y overlay en v2. Se sustituyó por entrega incremental en 3 hitos dentro de v1 manteniendo la base gráfica desde el Hito 1.
* **Tauri / WebView2 como stack de interfaz:** Descartada por análisis técnico (`egm-design`, `egm-codebase-details`, `egm-inventive-catalyst`) debido al consumo de RAM residente (100–250+ MB) y la latencia de arranque contrarios al requisito de velocidad.
* **Hook global de teclado `WH_KEYBOARD_LL` para `Print Screen`:** Descartada por análisis técnico y confirmada por el autor debido a bloqueo por UIPI en ventanas elevadas, timeouts silenciosos del sistema y falsos positivos heurísticos en antivirus/EDR.
* **Captura vía GDI (`BitBlt`) o wrappers simples de 8 bits (`xcap`/`screenshots`):** Descartadas por producir imágenes lavadas o quemadas en monitores HDR y no manejar `SDRWhiteLevel` ni topologías mixtas.
* **Blur gaussiano no destructivo sobre imagen base sin censurar en disco:** Descartada por riesgo de seguridad (reversibilidad parcial sobre texto monoespaciado y persistencia de API keys en claro en disco).

## Key Decisions & Staging for Next Steps

Decisiones cerradas listas para ingresar a `/egm-draft`:

1. **Stack y PoC de validación inicial:** Validar **Win32 + Direct2D + DirectWrite** (crate `windows`) contra tres compuertas medibles antes de expandir UI: (a) RAM en reposo en tray <25 MB, (b) latencia hotkey→overlay congelado <100 ms (<16 ms captura de frame), (c) texto editable multilínea con IME/ClearType + captura HDR→SDR fiel en monitores con DPI mixto.
2. **Arquitectura de Workspace y entrega en 3 hitos (v1 completa):**
   * **Hito 1 (núcleo utilizable día 1):** Cargo Workspace (`core`, `render`, `platform-win`, `storage`, `app`), residente tray + `RegisterHotKey` (desactivación asistida/reversible de `PrintScreenKeyForSnippingEnabled`), captura multi-monitor/DPI/HDR (área rectangular y pantalla completa), tarjeta flotante sin robo de foco estilo CleanShot, portapapeles atómico (`PNG` + `CF_DIBV5`), guardado atómico y copia de ruta (Windows / WSL).
   * **Hito 2 (editor completo para IA):** texto editable, flechas, formas (rectángulo, elipse, línea), lápiz, resaltador, numeración de pasos (`1, 2, 3...`), censura destructiva (bloque opaco / mosaico), recorte no destructivo (crop) y Undo/Redo por comandos con sincronización asíncrona debounced.
   * **Hito 3 (paridad final e historial):** captura de ventana (`DWMWA_EXTENDED_FRAME_BOUNDS` + filtro `DWMWA_CLOAKED`), temporizador (3/5/10 s antes del congelado), drag-and-drop saliente (`CF_HDROP` en hilo STA `OleInitialize`) e historial con thumbnails, re-edición de anotaciones no sensibles y retención configurable.
3. **Política de censura y almacenamiento:** Carpeta configurable del usuario exclusiva para PNGs limpios; metadatos/escenas/índice/logs en `%LOCALAPPDATA%` con `schema_version`; censura quemada destructivamente al persistir (editable solo en RAM durante la sesión activa).
4. **Compatibilidad mínima:** Windows 10 2004 (build 19041) y Windows 11; soporte explícito de rutas Windows y WSL al copiar ruta para agentes CLI.
5. **Observabilidad y rollback:** `tracing` rotativo por `capture_id`, acción "Copiar diagnóstico" en tray, y restauración garantizada del valor previo de `PrintScreenKeyForSnippingEnabled` al desactivar la opción o desinstalar.