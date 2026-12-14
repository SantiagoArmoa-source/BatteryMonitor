# Battery Monitor / Monitor de Baterías

[English](#english) | [Español](#español)

---

## English

### Overview

**Battery Monitor** is a lightweight, native Windows system tray battery monitor written in Rust using Win32 GDI/DIB rendering, `tray-icon`, and `hidapi`.

- **Ultralight & zero runtime dependencies:** Compiles to a standalone ~1 MB native executable (`battery-monitor.exe`) with no Electron, WebView2, or .NET runtime required.
- **~0% idle CPU/GPU:** Event-driven Win32 message loops and timed polling (configurable between `30s`, `45s`, `60s`, and `120s`).
- **Native light/dark theme adaptation:** Listens directly to `WM_SETTINGCHANGE` to adapt the system tray icon and taskbar overlay contrast to Windows light or dark mode.
- **Taskbar overlay & tray popup:**
  - Displays up to 4 active devices in a click-through-friendly, multi-monitor taskbar overlay (click the overlay or tray icon to toggle the main window).
  - Tray context menu with quick actions: Show/Hide, Refresh now, Taskbar overlay toggle, Start with Windows (`HKCU\...\Run`), and Exit.
  - Low-battery alert tracking with anti-spam hysteresis (triggers at `<= 15%` while discharging, clears at `>= 22%`).
  - Smart 2.4 GHz battery stabilization (`BatterySmoother`) filtering wake-up `0%`/`100%` transients, blocking discharge voltage-sag rebounds (`+1%..=+6%`), and smoothing noisy jumps with integer EMA while immediately accepting battery swaps (`>= 15%`).
  - Single-instance lock that focuses the existing window if launched again.

### Supported Providers & Peripherals

- **Bluetooth (Classic & LE):** Windows SetupAPI / `DEVPKEY_BLUETOOTH_BATTERY` (`BTHENUM`, `BTHLEDevice`, `BTHLE`, `BTH`).
- **Xbox / XInput:** Xbox Wireless and Xbox 360 gamepads via `XInputGetBatteryInformation` (with automatic deduplication when an Xbox controller is also exposed over Bluetooth).
- **HID Wireless & USB (`hidapi`):**
  - **Logitech:** HID++ devices (Unifying, Bolt, Lightspeed receivers).
  - **Redragon & CompX / Beken / VXE / ATK / MCHOSE:** 2.4 GHz mouse receivers.
  - **OEM 64-byte mice:** Attack Shark X11 and Ajazz AJ-series.
  - **Razer, SteelSeries, Corsair, HyperX:** Wireless mice and headsets (Arctis, Void/Bragi/Slipstream, Cloud Flight / Cloud II / Cloud Alpha / Cloud III Wireless, etc.).
  - **Other headsets & controllers:** Audeze Maxwell, Roccat Elo 7.1 Air, Sony Pulse 3D, DualSense / DualShock 4 (USB).

### Included Binaries

- `battery-monitor.exe` — Main Windows tray application and taskbar overlay (`windows_subsystem = "windows"` in release).
- `probe_mouse.exe` — Optional CLI diagnostic helper to inspect raw HID battery packets on CompX (`0x3554`, `0x25A7`, `0x373B`) and OEM 64-byte (`0x1D57`, `0x3151`) 2.4 GHz mouse receivers.

### Download (Windows)

1. Go to the [**Releases**](https://github.com/SantiagoArmoa-source/BatteryMonitor/releases) page.
2. Download `battery-monitor.exe`.
3. Run `battery-monitor.exe` directly — no installation required. Settings are stored automatically in `%APPDATA%\battery-monitor\config.ini`.

### Build from Source

#### Requirements

- Windows 10 or Windows 11 (x64)
- [Rust toolchain](https://rustup.rs/) (`rust-version = 1.88` or newer)
- Visual Studio C++ Build Tools + Windows SDK (provides MSVC linker and `rc.exe` used by `build.rs` to embed the icon and version metadata; MinGW `windres` is also supported on `gnu` targets)

#### Commands

```powershell
# Run the test suite
cargo test

# Build optimized release binaries (battery-monitor.exe and probe_mouse.exe)
cargo build --release
```

Release binaries will be generated under `target\release\`.

### License

Distributed under the MIT License. See [LICENSE](LICENSE) for details.

---

## Español

### Descripción

**Monitor de Baterías** (`Battery Monitor`) es un monitor de batería nativo y ultraligero para la bandeja del sistema de Windows, escrito en Rust con renderizado nativo Win32 GDI/DIB, `tray-icon` e `hidapi`.

- **Ultraligero y sin dependencias de runtime:** Se compila en un ejecutable nativo independiente de ~1 MB (`battery-monitor.exe`), sin Electron, WebView2 ni .NET.
- **Consumo ~0% de CPU/GPU en reposo:** Bucle de mensajes Win32 orientado a eventos y sondeo configurable (`30s`, `45s`, `60s` y `120s`).
- **Escucha nativa de tema claro/oscuro:** Escucha `WM_SETTINGCHANGE` para adaptar automáticamente el icono de la bandeja y el contraste del overlay en la barra de tareas al tema claro u oscuro de Windows.
- **Overlay en barra de tareas y panel emergente:**
  - Muestra hasta 4 dispositivos activos directamente sobre la barra de tareas (con soporte multimonitor; haz clic en el overlay o en el icono de bandeja para mostrar/ocultar la ventana principal).
  - Menú contextual en bandeja con acciones rápidas: *Mostrar / Ocultar*, *Actualizar ahora*, *Mostrar en barra de tareas*, *Iniciar con Windows* (`HKCU\...\Run`) y *Salir*.
  - Alertas de batería baja con histéresis anti-spam (se activa en `<= 15%` al descargarse y se restablece en `>= 22%`).
  - Estabilización inteligente de batería para receptores 2.4 GHz (`BatterySmoother`) que filtra transitorios `0%`/`100%` al despertar, bloquea rebotes por caída de voltaje en descarga (`+1%..=+6%`) y suaviza saltos con EMA entero sin retrasar cambios físicos de pila (`>= 15%`).
  - Control de instancia única: al abrir una segunda instancia, enfoca la ventana ya abierta.

### Proveedores y Periféricos Soportados

- **Bluetooth (Classic y LE):** Windows SetupAPI / `DEVPKEY_BLUETOOTH_BATTERY` (`BTHENUM`, `BTHLEDevice`, `BTHLE`, `BTH`).
- **Xbox / XInput:** Mandos Xbox Wireless y Xbox 360 mediante `XInputGetBatteryInformation` (con deduplicación automática cuando un mando Xbox también aparece por Bluetooth).
- **Periféricos HID 2.4 GHz y USB (`hidapi`):**
  - **Logitech:** Dispositivos HID++ (receptores Unifying, Bolt y Lightspeed).
  - **Redragon y CompX / Beken / VXE / ATK / MCHOSE:** Receptores 2.4 GHz para mouse.
  - **Mouses OEM de 64 bytes:** Attack Shark X11 y serie Ajazz AJ.
  - **Razer, SteelSeries, Corsair, HyperX:** Mouses y auriculares inalámbricos (Arctis, Void/Bragi/Slipstream, Cloud Flight / Cloud II / Cloud Alpha / Cloud III Wireless, etc.).
  - **Otros auriculares y mandos:** Audeze Maxwell, Roccat Elo 7.1 Air, Sony Pulse 3D, DualSense / DualShock 4 (USB).

### Binarios Incluidos

- `battery-monitor.exe` — Aplicación principal de bandeja de sistema y overlay de barra de tareas (`windows_subsystem = "windows"` en release).
- `probe_mouse.exe` — Utilidad CLI opcional de diagnóstico para inspeccionar paquetes HID de batería en receptores 2.4 GHz CompX (`0x3554`, `0x25A7`, `0x373B`) y OEM de 64 bytes (`0x1D57`, `0x3151`).

### Descarga (Windows)

1. Ve a la pestaña [**Releases**](https://github.com/SantiagoArmoa-source/BatteryMonitor/releases) del repositorio.
2. Descarga `battery-monitor.exe`.
3. Ejecuta `battery-monitor.exe` directamente sin instalar nada. La configuración se guarda automáticamente en `%APPDATA%\battery-monitor\config.ini`.

### Compilación desde código fuente

#### Requisitos

- Windows 10 o Windows 11 (x64)
- [Toolchain de Rust](https://rustup.rs/) (`rust-version = 1.88` o superior)
- Visual Studio C++ Build Tools + Windows SDK (incluye el linker MSVC y `rc.exe` que utiliza `build.rs` para incrustar el icono y los metadatos de versión; también compatible con `windres` en targets GNU)

#### Comandos

```powershell
# Ejecutar los tests
cargo test

# Compilar los binarios release optimizados (battery-monitor.exe y probe_mouse.exe)
cargo build --release
```

Los binarios compilados se generan en `target\release\`.

### Licencia

Distribuido bajo la licencia MIT. Consulta el archivo [LICENSE](LICENSE) para más detalles.
