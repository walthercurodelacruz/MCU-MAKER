# MCU Maker v1.4.0 en Linux Desktop (Ubuntu / Debian `.deb` y Fedora / RHEL / openSUSE `.rpm`)

<p align="left">
  <img src="https://img.shields.io/badge/Version-1.4.0-10B981?style=flat-square&logo=semanticrelease&logoColor=white" alt="Version 1.4.0" />
  <img src="https://img.shields.io/badge/Ubuntu-24.04%2B-E95420?style=flat-square&logo=ubuntu&logoColor=white" alt="Ubuntu" />
  <img src="https://img.shields.io/badge/Debian-12%2B-A81D33?style=flat-square&logo=debian&logoColor=white" alt="Debian" />
  <img src="https://img.shields.io/badge/Fedora-39%2B%20%7C%20RHEL%209%2B-51A2DA?style=flat-square&logo=fedora&logoColor=white" alt="Fedora / RHEL" />
  <img src="https://img.shields.io/badge/Branch-Team__Linux-E95420?style=flat-square&logo=linux&logoColor=white" alt="Team_Linux" />
  <img src="https://img.shields.io/badge/Desarrollador-Walther%20Curo%20De%20La%20Cruz-06B6D4?style=flat-square&logo=github&logoColor=white" alt="Desarrollador" />
</p>

## 1. Instalación por Distribución

### A. Ubuntu 24.04 LTS+ / Debian 12+ y derivados (`.deb`)

```bash
sudo apt install ./dist-installer/mcu-maker_1.4.0_amd64.deb
```

Para desinstalar:

```bash
sudo apt remove mcu-maker
```

### B. Fedora 39+ / RHEL 9+ / Rocky / AlmaLinux / openSUSE (`.rpm`)

```bash
# En Fedora / RHEL / Rocky / AlmaLinux:
sudo dnf install ./dist-installer/mcu-maker-1.4.0-1.x86_64.rpm

# En openSUSE:
sudo zypper install ./dist-installer/mcu-maker-1.4.0-1.x86_64.rpm
```

Para desinstalar:

```bash
sudo dnf remove mcu-maker
```

### C. Paquete Portable Universal (`.AppImage`)

```bash
chmod +x ./dist-installer/MCU-Maker-1.4.0-x86_64.AppImage
./dist-installer/MCU-Maker-1.4.0-x86_64.AppImage
```

> [!NOTE]
> Los paquetes `.deb` y `.rpm` instalan la suite en `/opt/mcu-maker`, registran el ejecutable `/usr/bin/mcu-maker` y agregan **MCU Maker** al menú de aplicaciones de escritorio. Los datos de usuario (`wifi_config.json`, caché de compilación SHA-256 en `artifacts/`) se almacenan en `~/.local/share/mcu-maker`.

> [!IMPORTANT]
> Desde v1.3.0 los paquetes Linux incluyen los **4 cores de Arduino empaquetados 100% offline** (`arduino:avr`, `ATTinyCore:avr`, `esp32:esp32` y `rp2040:rp2040`), por lo que la primera compilación no requiere conexión a Internet. El servidor los detecta automáticamente vía `find_bundled_arduino_data_dir()`.

---

## 2. Compilar los Instaladores desde Código Fuente

```bash
# 1. Instalar dependencias del sistema (detecta automáticamente apt-get, dnf o zypper),
#    Rust, Arduino CLI y libudev (libudev-dev / systemd-udev-devel / libudev-devel)
./install-deps-linux.sh

# 2. Descargar y sincronizar el runtime QEMU (.so) y las 4 ROMs oficiales de ESP32
./scripts/download-qemu-runtime.sh

# 3. Ejecutar la suite integral de QA local (incluyendo pruebas de integración QEMU / Arduino CLI)
./scripts/qa-local.sh --install --include-ignored

# 4. Construir los paquetes de distribución para Linux
./build-installer.sh      # Genera dist-installer/mcu-maker_1.4.0_amd64.deb
./build-rpm.sh            # Genera dist-installer/mcu-maker-1.4.0-1.x86_64.rpm
./build-appimage.sh       # Genera dist-installer/MCU-Maker-1.4.0-x86_64.AppImage
```

> [!NOTE]
> Los tres scripts de build generan automáticamente los cores offline (`scripts/prepare-offline-cores.sh`, equivalente en bash del `.ps1` de Windows) si `prebuilt/arduino-data/` aún no existe — solo ocurre la primera vez y el resultado queda cacheado para builds posteriores. Flags disponibles: `--force` (reaprovisionar), `--no-prune` (conservar herramientas de depuración) y `--skip-verify` (omitir la compilación de verificación de las 9 placas).

---

## 3. Estado de Compatibilidad por Componente en Linux

| Componente | Estado Linux | Notas Técnicas |
| :--- | :---: | :--- |
| Interfaz web (React SPA) | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | 100% paridad funcional con Windows (9 placas canónicas) |
| Servidor Rust (`mcu-maker-server`) y Arduino CLI | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | TLS en Rust puro (`rustls-tls`) sin dependencia de `libssl.so` del host; streaming y caché SHA-256 |
| Lanzador (`egui`, Wayland y X11) | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Renderizado nativo OpenGL; resolución de manuales en `/opt/mcu-maker` |
| Simulación AVR y RP2040 | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | En navegador (`avr8js` / `rp2040js`) + co-simulación analógica `ngspice-WASM` |
| Simulación ESP32 / ESP32-S3 / ESP32-C3 (QEMU) | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | `libqemu-xtensa.so`, `libqemu-riscv32.so` y las 4 ROMs oficiales (`esp32-v3-rom.bin`, `esp32-v3-rom-app.bin`, `esp32c3-rom.bin`, `esp32s3_rev0_rom.bin`) |
| Pasarela IoT LAN (`/iot/` y `/api/gateway/`) | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Proxy HTTP con preservación de `<sessionId>::<boardId>` y eventos `wifi_status` |
| Empaquetado Nativo `.deb` y `.rpm` | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Generación verificada con `dpkg-deb` y `rpmbuild`; `libudev1` (`.deb`) / `systemd-libs` (`.rpm`) como dependencias |
| **Modo Puente USB/COM para Arduino IDE** *(nuevo v1.3.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | **PTY nativo** en Linux o puente TCP/RFC2217 sin drivers; emula los bootloaders STK500v1, STK500v2 y ESP-SLIP (`esptool`) con Monitor Serie bidireccional para Uno, Nano, Mega, ESP32, ESP32-S3 y ESP32-C3 |
| **Integración nativa Arduino IDE 2.x — `mcu-maker-ide-bridge`** *(nuevo v1.3.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | 100% Rust, **0 drivers de kernel**; arquitectura oficial *Pluggable Discovery / Pluggable Monitor* de Arduino CLI: al activar el Modo Puente, la placa aparece en *Herramientas → Puerto* como `mcumaker://<placa>`; *Subir* carga el firmware en el simulador y el Monitor Serie / Serial Plotter funciona en ambos sentidos. Registra la integración sin permisos de administrador (`platform.local.txt`) |
| **Warmup de placas** *(nuevo v1.3.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Precalentamiento de las 9 placas canónicas en segundo plano para compilaciones de primer uso instantáneas |
| **Cores 100% offline empaquetados** *(nuevo v1.3.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | 4 cores aprovisionados por `scripts/prepare-offline-cores.sh`, podados (~2.77 GB tras eliminar GDB/OpenOCD/ESP32-S2/btstack no-RP2040) y verificados con compilación real offline de las 9 placas canónicas |
| **Warmup real `core.a` + botón Forzar Optimización** *(nuevo v1.4.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Verifica `core.a` + `build.options.json` en disco, sincroniza `additionalFiles`/`sketchLocation` para evitar recompilar el core, precarga librerías estándar (`Wire`, `SPI`, `WiFi`, `WebServer`) y `DEFAULT_EDITOR_SKETCH` en caché SHA-256 |
| **Seguridad loopback / CORS y optimización post-warmup x5** *(nuevo v1.4.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Middleware Axum que restringe endpoints administrativos (`/api/flash/*`, `/api/serial-bridge/*`, `/api/warmup/*`, `/api/cache/clear`, etc.) a loopback y bloquea orígenes cruzados no confiables, manteniendo abierto `/iot/` en LAN |
| **Formato oficial `.mcum` + asociación MIME Linux** *(nuevo v1.4.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Registra `application/x-mcu-maker+json` (`*.mcum`) en `/usr/share/mime/packages/mcu-maker.xml` y en `mcu-maker.desktop` con actualización automática vía `update-mime-database` y `update-desktop-database` en `.deb` y `.rpm` |
| **Español por defecto, menú Ayuda y auto-ruteo de cables** *(nuevo v1.4.0)* | ![PASS](https://img.shields.io/badge/Status-PASS-10B981?style=flat-square) | Idioma `es` en ruta raíz sin prefijo, menú Ayuda renovado y ruteo automático ortogonal de cables |

---

## 4. Permisos Serie (Modo Puente USB/COM con Hardware Real)

El Modo Puente accede a los dispositivos serie `/dev/ttyUSB*` y `/dev/ttyACM*`. En Linux esto requiere pertenecer al grupo `dialout`:

```bash
# Verificar si tu usuario ya tiene acceso
groups | grep -q dialout && echo "OK" || echo "Falta agregar a dialout"

# Agregar el usuario al grupo (cerrar sesión y volver a entrar para que surta efecto)
sudo usermod -aG dialout $USER
```

> [!NOTE]
> Los postinst de los paquetes `.deb` y `.rpm` muestran un aviso automático durante la instalación si el usuario no está en el grupo `dialout`. La enumeración rica de puertos serie (metadatos USB de fabricante/producto) usa `libudev`: paquete `libudev1` en Debian/Ubuntu, `systemd-libs` en Fedora/RHEL/openSUSE, y `libudev.so.1` empotrada en el AppImage para compatibilidad universal.