#!/usr/bin/env bash
#
# prepare-offline-cores.sh - Aprovisiona un directorio portable y 100% offline
# (`prebuilt/arduino-data`) con los 4 cores oficiales de Arduino CLI para las
# 9 placas soportadas por MCU Maker en Linux x86_64:
#   - arduino:avr         (Arduino Uno, Nano, Mega 2560)
#   - ATTinyCore:avr      (ATtiny85)
#   - esp32:esp32@2.0.17  (ESP32, ESP32-S3, ESP32-C3)
#   - rp2040:rp2040       (Raspberry Pi Pico, Raspberry Pi Pico W)
#
# Equivalente en bash de `prepare-offline-cores.ps1` (Windows). Instala los
# toolchains de compilación en una carpeta aislada dentro de
# `prebuilt/arduino-data` sin hardcodear rutas absolutas en `arduino-cli.yaml`,
# limpia archivos temporales/staging y verifica compilación real de las 9 placas.
# El servidor (mcu-maker-server) detecta este directorio automáticamente vía
# `find_bundled_arduino_data_dir()` (junto al ejecutable o en /opt/mcu-maker).
#
# Uso:      ./scripts/prepare-offline-cores.sh [--force] [--no-prune] [--skip-verify]
#
#   --force       Reinstala aunque los cores ya aparezcan instalados.
#   --no-prune    No elimina herramientas no usadas en simulación (GDB, OpenOCD, ESP32-S2).
#   --skip-verify Omite la prueba de compilación de las 9 placas al finalizar.
#

set -euo pipefail

FORCE=0
NO_PRUNE=0
SKIP_VERIFY=0
for arg in "$@"; do
  case "$arg" in
    --force|-f) FORCE=1 ;;
    --no-prune) NO_PRUNE=1 ;;
    --skip-verify) SKIP_VERIFY=1 ;;
  esac
done

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

CLI="$ROOT/prebuilt/arduino-cli-linux/arduino-cli"
DATA_DIR="$ROOT/prebuilt/arduino-data"
STAGING_DIR="$DATA_DIR/staging"
CONFIG_YAML="$DATA_DIR/arduino-cli.yaml"

ADDITIONAL_URLS="https://espressif.github.io/arduino-esp32/package_esp32_index.json,https://github.com/earlephilhower/arduino-pico/releases/download/global/package_rp2040_index.json,http://drazzy.com/package_drazzy.com_index.json"

CORE_IDS=("arduino:avr" "ATTinyCore:avr" "esp32:esp32" "rp2040:rp2040")
CORE_SPECS=("arduino:avr" "ATTinyCore:avr" "esp32:esp32@2.0.17" "rp2040:rp2040")
CORE_LABELS=("Arduino AVR (Uno / Nano / Mega)" "ATtinyCore (ATtiny85)" "ESP32 v2.0.17 (ESP32 / S3 / C3)" "Raspberry Pi Pico (RP2040 / Pico W)")

echo "==================================================================="
echo "   MCU MAKER - APROVISIONADOR DE COMPILADORES OFFLINE (LINUX)"
echo "==================================================================="

# 1. Asegurar arduino-cli de Linux
if [ ! -x "$CLI" ]; then
  echo "--> Descargando Arduino CLI para Linux..."
  "$ROOT/scripts/download-qemu-runtime.sh" --skip-cores >/dev/null
  if [ ! -x "$CLI" ]; then
    echo "[ERROR] No se pudo obtener prebuilt/arduino-cli-linux/arduino-cli."
    exit 1
  fi
fi

mkdir -p "$DATA_DIR" "$STAGING_DIR/packages"

# 2. Escribir arduino-cli.yaml portable (sin rutas absolutas)
cat > "$CONFIG_YAML" <<'EOF'
board_manager:
  additional_urls:
    - https://espressif.github.io/arduino-esp32/package_esp32_index.json
    - https://github.com/earlephilhower/arduino-pico/releases/download/global/package_rp2040_index.json
    - http://drazzy.com/package_drazzy.com_index.json
EOF

# Entorno aislado para arduino-cli (no toca ~/.arduino15 del usuario)
export ARDUINO_DIRECTORIES_DATA="$DATA_DIR"
export ARDUINO_DIRECTORIES_DOWNLOADS="$STAGING_DIR"

# 3. Consultar cores actualmente instalados en prebuilt/arduino-data
INSTALLED_LIST="$("$CLI" --config-file "$CONFIG_YAML" core list 2>/dev/null || true)"

MISSING_IDX=()
for i in "${!CORE_IDS[@]}"; do
  if [ "$FORCE" -eq 1 ] || ! echo "$INSTALLED_LIST" | grep -qF "${CORE_IDS[$i]}"; then
    MISSING_IDX+=("$i")
  else
    echo "  [OK] ${CORE_LABELS[$i]} ya instalado."
  fi
done

if [ "${#MISSING_IDX[@]}" -gt 0 ]; then
  # Reutilizar cache local de descargas del usuario (~/.arduino15/staging/packages)
  LOCAL_STAGING="$HOME/.arduino15/staging/packages"
  if [ -d "$LOCAL_STAGING" ]; then
    CACHED_COUNT="$(find "$LOCAL_STAGING" -maxdepth 1 -type f 2>/dev/null | wc -l)"
    if [ "$CACHED_COUNT" -gt 0 ]; then
      echo "--> Reutilizando $CACHED_COUNT archivos ya descargados desde $LOCAL_STAGING..."
      for f in "$LOCAL_STAGING"/*; do
        [ -f "$f" ] || continue
        dest="$STAGING_DIR/packages/$(basename "$f")"
        [ -e "$dest" ] || cp -f "$f" "$dest"
      done
    fi
  fi

  echo ""
  echo "--> Actualizando indices de plataformas..."
  "$CLI" --config-file "$CONFIG_YAML" core update-index --additional-urls "$ADDITIONAL_URLS"

  for i in "${MISSING_IDX[@]}"; do
    echo ""
    echo "--> Instalando ${CORE_LABELS[$i]} [${CORE_SPECS[$i]}]..."
    "$CLI" --config-file "$CONFIG_YAML" core install "${CORE_SPECS[$i]}" --additional-urls "$ADDITIONAL_URLS"
  done
fi

# 4. Limpiar staging/ y tmp/ (archivos comprimidos temporales no necesarios en runtime)
echo ""
echo "--> Limpiando archivos temporales de descarga (staging/ y tmp/)..."
rm -rf "$STAGING_DIR" "$DATA_DIR/tmp"

# 5. Poda opcional de binarios de depuración física / placas no soportadas
#    para reducir el peso del instalador
if [ "$NO_PRUNE" -eq 0 ]; then
  echo "--> Podando herramientas no usadas en simulacion (GDB / OpenOCD / ESP32-S2 / RP2350-RISCV)..."
  PRUNE_TARGETS=(
    "packages/esp32/tools/riscv32-esp-elf-gdb"
    "packages/esp32/tools/xtensa-esp-elf-gdb"
    "packages/esp32/tools/openocd-esp32"
    "packages/esp32/tools/xtensa-esp32s2-elf-gcc"
    "packages/esp32/hardware/esp32/2.0.17/tools/sdk/esp32s2"
    "packages/rp2040/tools/pqt-openocd"
    "packages/rp2040/tools/pqt-gcc-riscv"
  )
  for rel in "${PRUNE_TARGETS[@]}"; do
    full="$DATA_DIR/$rel"
    if [ -d "$full" ]; then
      sz_kb="$(du -sk "$full" 2>/dev/null | cut -f1)"
      rm -rf "$full"
      echo "    - Eliminado $rel ($(( sz_kb / 1024 )) MB ahorrados)"
    fi
  done

  # Eliminar ports no-RP2040 dentro de pico-sdk/lib/btstack/port (stm32, renesas, zephyr, etc.)
  RP2040_HW="$DATA_DIR/packages/rp2040/hardware/rp2040"
  if [ -d "$RP2040_HW" ]; then
    for ver_dir in "$RP2040_HW"/*/; do
      [ -d "$ver_dir" ] || continue
      bt_port="$ver_dir/pico-sdk/lib/btstack/port"
      [ -d "$bt_port" ] || continue
      for port_dir in "$bt_port"/*/; do
        [ -d "$port_dir" ] || continue
        name="$(basename "$port_dir")"
        case "$name" in
          arduino*|rp2040*) continue ;;
        esac
        sz_kb="$(du -sk "$port_dir" 2>/dev/null | cut -f1)"
        if [ "${sz_kb:-0}" -gt 0 ]; then
          rm -rf "$port_dir"
          echo "    - Eliminado port btstack no-RP2040 '$name' ($(( sz_kb / 1024 )) MB ahorrados)"
        fi
      done
    done
  fi
fi

# 6. Verificación de compilación offline para las 9 placas canónicas
if [ "$SKIP_VERIFY" -eq 0 ]; then
  echo ""
  echo "--> Verificando compilacion OFFLINE de las 9 placas soportadas..."
  # Copia aislada del directorio de datos: la compilación de verificación puede
  # recrear staging/ dentro de DATA_DIR (locks, resoluciones de paquetes); se
  # verifica sobre la copia para que el directorio final empaquetado quede limpio.
  VERIFY_DATA_DIR="$(mktemp -d "${TMPDIR:-/tmp}/mcu-maker-offline-a15-XXXXXX")"
  cp -a "$DATA_DIR/." "$VERIFY_DATA_DIR/"
  VERIFY_CONFIG="$VERIFY_DATA_DIR/arduino-cli.yaml"
  # Reapuntar AMBOS directorios a la copia: arduino-cli recrea el directorio de
  # descargas (staging) al arrancar, y no debe ensuciar DATA_DIR definitivo.
  export ARDUINO_DIRECTORIES_DATA="$VERIFY_DATA_DIR"
  export ARDUINO_DIRECTORIES_DOWNLOADS="$VERIFY_DATA_DIR/staging"

  BOARDS_NAMES=("Arduino Uno" "Arduino Nano" "Arduino Mega 2560" "ATtiny85" "Raspberry Pi Pico" "Raspberry Pi Pico W" "ESP32 DevKit" "ESP32-S3 DevKit" "ESP32-C3 DevKit")
  BOARDS_FQBN=(
    "arduino:avr:uno"
    "arduino:avr:nano:cpu=atmega328"
    "arduino:avr:mega"
    "ATTinyCore:avr:attinyx5:chip=85,clock=16pll"
    "rp2040:rp2040:rpipico"
    "rp2040:rp2040:rpipicow"
    "esp32:esp32:esp32:FlashMode=dio"
    "esp32:esp32:esp32s3:FlashMode=dio"
    "esp32:esp32:esp32c3:FlashMode=dio"
  )

  VERIFY_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/mcu-maker-offline-verify-XXXXXX")"
  SKETCH_DIR="$VERIFY_ROOT/blink_check"
  mkdir -p "$SKETCH_DIR"
  printf 'void setup() {}\nvoid loop() {}\n' > "$SKETCH_DIR/blink_check.ino"

  cleanup() { rm -rf "$VERIFY_ROOT" "$VERIFY_DATA_DIR"; }
  trap cleanup EXIT

  for i in "${!BOARDS_FQBN[@]}"; do
    out_dir="$VERIFY_ROOT/$(echo "${BOARDS_NAMES[$i]}" | tr -c 'a-zA-Z0-9' '_')"
    mkdir -p "$out_dir"
    printf "  [TEST] %-22s (%s)... " "${BOARDS_NAMES[$i]}" "${BOARDS_FQBN[$i]}"
    start_ts="$(date +%s)"
    if "$CLI" --config-file "$VERIFY_CONFIG" compile --fqbn "${BOARDS_FQBN[$i]}" --jobs 0 --output-dir "$out_dir" "$SKETCH_DIR" > "$out_dir/compile.log" 2>&1; then
      elapsed=$(( $(date +%s) - start_ts ))
      echo "OK (${elapsed}s)"
    else
      echo "FALLO"
      tail -n 30 "$out_dir/compile.log" || true
      echo "[ERROR] Fallo la compilacion de verificacion para ${BOARDS_NAMES[$i]} (${BOARDS_FQBN[$i]})."
      exit 1
    fi
  done
fi

TOTAL_KB="$(du -sk "$DATA_DIR" 2>/dev/null | cut -f1)"
echo ""
echo "==================================================================="
echo " [OK] Compiladores offline listos en: $DATA_DIR"
echo "      Tamano descomprimido total: $(awk -v k="${TOTAL_KB:-0}" 'BEGIN { printf "%.2f GB", k / 1048576 }')"
echo "==================================================================="