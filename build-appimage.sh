#!/usr/bin/env bash
#
# build-appimage.sh - Empaqueta MCU Maker como un binario portable AppImage (x86_64)
# Todo-en-uno: incluye servidor Rust, lanzador gráfico, worker QEMU, Arduino CLI,
# pyserial embebido, artefactos precompilados y frontend.
# No requiere permisos de root (sudo) para ejecutarse en ningún Linux.
#
# Uso: ./build-appimage.sh
#

set -euo pipefail

VERSION="1.4.0"
APP_NAME="MCU-Maker"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

DIST_DIR="$ROOT/dist-installer"
APPDIR="$ROOT/build-appdir"
APPIMAGETOOL="$ROOT/prebuilt/appimagetool-x86_64.AppImage"

echo "==================================================================="
echo "     MCU MAKER v${VERSION} - CREADOR DE PAQUETE PORTABLE (AppImage)"
echo "==================================================================="

[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"

need() { command -v "$1" >/dev/null 2>&1 || { echo "[ERROR] Falta '$1'. $2"; exit 1; }; }
need cargo "Instale Rust: https://rustup.rs"
need curl  "sudo apt install curl (o sudo dnf install curl)"

# 1. Compilación Release de Rust
echo "[1/5] Compilando suite Rust (release)..."
cargo build --manifest-path rust/Cargo.toml --release

# 2. Frontend
echo "[2/5] Verificando compilación frontend (dist)..."
NEED_FE_BUILD=0
if [ ! -f frontend/dist/index.html ] || [ "${FORCE_FRONTEND_BUILD:-0}" = "1" ]; then
  NEED_FE_BUILD=1
elif [ frontend/package.json -nt frontend/dist/index.html ] \
  || [ -n "$(find frontend/src frontend/public -newer frontend/dist/index.html -print -quit 2>/dev/null)" ]; then
  NEED_FE_BUILD=1
fi
if [ "$NEED_FE_BUILD" -eq 1 ]; then
  (
    cd frontend
    if [ ! -d node_modules ]; then
      npm install --legacy-peer-deps
    fi
    npm run build:docker
  )
else
  echo "--> frontend/dist ya está actualizado."
fi

# 3. Preparar AppDir
echo "[3/5] Ensamblando AppDir..."
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/lib" \
         "$APPDIR/usr/share/mcu-maker/frontend" \
         "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-cli" \
         "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/fw" \
         "$APPDIR/usr/share/mcu-maker/prebuilt/python_libs" \
         "$APPDIR/usr/share/mcu-maker/prebuilt/artifacts" \
         "$APPDIR/usr/share/mcu-maker/sdk" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/mime/packages" \
         "$APPDIR/usr/share/icons/hicolor/512x512/apps"

# Copiar binarios compilados
for b in mcu-maker-launcher mcu-maker-server mcu-maker-worker mcu-maker-ide-bridge; do
  install -m 0755 "rust/target/release/$b" "$APPDIR/usr/bin/$b"
done

# Copiar frontend, SDK, pyserial, artefactos precompilados y documentación
cp -r frontend/dist "$APPDIR/usr/share/mcu-maker/frontend/dist"
if [ -d "sdk" ]; then
  cp -a sdk/* "$APPDIR/usr/share/mcu-maker/sdk/"
fi
if [ -d "prebuilt/python_libs" ]; then
  cp -a prebuilt/python_libs/* "$APPDIR/usr/share/mcu-maker/prebuilt/python_libs/"
fi
if [ -d "prebuilt/artifacts" ] && compgen -G "prebuilt/artifacts/*.json" >/dev/null; then
  cp -a prebuilt/artifacts/*.json "$APPDIR/usr/share/mcu-maker/prebuilt/artifacts/"
fi
install -m 0644 LICENSE "$APPDIR/usr/share/mcu-maker/LICENSE"
install -m 0644 README.md "$APPDIR/usr/share/mcu-maker/README.md"
[ -f MANUAL_PROYECTO_V1.md ] && install -m 0644 MANUAL_PROYECTO_V1.md "$APPDIR/usr/share/mcu-maker/MANUAL_PROYECTO_V1.md"

# Copiar Arduino CLI
if [ -f "prebuilt/arduino-cli-linux/arduino-cli" ]; then
  install -m 0755 "prebuilt/arduino-cli-linux/arduino-cli" "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-cli/arduino-cli"
elif [ -f "prebuilt/arduino-cli/arduino-cli" ]; then
  install -m 0755 "prebuilt/arduino-cli/arduino-cli" "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-cli/arduino-cli"
fi

# Cores offline empaquetados (prebuilt/arduino-data): AppImage 100% offline al
# primer uso. El servidor los detecta vía find_bundled_arduino_data_dir() al
# estar junto a los binarios / en usr/share/mcu-maker/prebuilt. Se genera una
# sola vez y se reutiliza entre builds.
if [ ! -f "prebuilt/arduino-data/arduino-cli.yaml" ]; then
  echo "--> Generando cores offline prebuilt/arduino-data (solo la primera vez)..."
  "$ROOT/scripts/prepare-offline-cores.sh" --skip-verify || echo "[AVISO] No se pudieron aprovisionar los cores offline; el AppImage descargará los cores en el primer uso."
fi
if [ -d "prebuilt/arduino-data/packages" ]; then
  echo "--> Incluyendo cores offline empaquetados (prebuilt/arduino-data)..."
  mkdir -p "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-data"
  cp -a "prebuilt/arduino-data/." "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-data/"
  # Algunos cores (p.ej. ATTinyCore) traen scripts .sh sin permiso de ejecución en su
  # tarball original; con el directorio de solo lectura del AppImage cualquier hook
  # `chmod +x` durante la compilación falla con "Operation not permitted".
  # Normalizamos los permisos aquí (en build, cuando aún somos dueño de los archivos).
  find "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-data" -name "*.sh" -exec chmod a+x {} +
  chmod -R a+rX "$APPDIR/usr/share/mcu-maker/prebuilt/arduino-data"
fi

# Copiar QEMU Runtime (ROMs en raíz y fw/ + librerías .so)
for rom in prebuilt/qemu_runtime/*.bin; do
  if [ -f "$rom" ]; then
    install -m 0644 "$rom" "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/"
    install -m 0644 "$rom" "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/fw/"
  fi
done
if [ -d "prebuilt/qemu_runtime/fw" ]; then
  for rom in prebuilt/qemu_runtime/fw/*.bin; do
    if [ -f "$rom" ]; then
      install -m 0644 "$rom" "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/"
      install -m 0644 "$rom" "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/fw/"
    fi
  done
fi
if compgen -G "prebuilt/qemu_runtime_linux/*.so*" >/dev/null; then
  cp -a prebuilt/qemu_runtime_linux/*.so* "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/"
  cp -a prebuilt/qemu_runtime_linux/*.so* "$APPDIR/usr/lib/"
elif compgen -G "prebuilt/qemu_runtime/*.so*" >/dev/null; then
  cp -a prebuilt/qemu_runtime/*.so* "$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime/"
  cp -a prebuilt/qemu_runtime/*.so* "$APPDIR/usr/lib/"
fi

# Bundle de libudev para enumeración serie rica del Modo Puente (serialport+libudev).
# Se incluye en usr/lib para que el AppImage funcione también en distros sin libudev
# en el sistema (patrones antiguos de udev, etc.).
for udev_lib in libudev.so.1 libudev.so; do
  src="$(ldconfig -p 2>/dev/null | grep -m1 "$udev_lib " | awk '{print $NF}')" || true
  if [ -n "${src:-}" ] && [ -f "$src" ]; then
    install -m 0644 "$src" "$APPDIR/usr/lib/" 2>/dev/null || true
  fi
done

# Icono y .desktop
install -m 0644 frontend/public/android-chrome-512.png "$APPDIR/mcu-maker.png"
install -m 0644 frontend/public/android-chrome-512.png "$APPDIR/usr/share/icons/hicolor/512x512/apps/mcu-maker.png"

cat > "$APPDIR/usr/share/mime/packages/mcu-maker.xml" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-mcu-maker+json">
    <comment>Proyecto de MCU Maker (.mcum)</comment>
    <sub-class-of type="application/json"/>
    <glob pattern="*.mcum"/>
    <icon name="mcu-maker"/>
  </mime-type>
</mime-info>
EOF
chmod 0644 "$APPDIR/usr/share/mime/packages/mcu-maker.xml"

cat > "$APPDIR/mcu-maker.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=MCU Maker
Comment=Plataforma abierta de simulación de microcontroladores
Exec=AppRun %f
Icon=mcu-maker
Terminal=false
Categories=Development;Electronics;Education;
MimeType=application/x-mcu-maker+json;
StartupWMClass=MCU Maker Launcher
EOF

# AppRun: script ejecutable de entrada
cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
SELF=$(readlink -f "$0")
APPDIR=$(dirname "$SELF")

export PATH="$APPDIR/usr/bin:$APPDIR/usr/share/mcu-maker/prebuilt/arduino-cli:$PATH"
export LD_LIBRARY_PATH="$APPDIR/usr/lib:$APPDIR/usr/share/mcu-maker/prebuilt/qemu_runtime:${LD_LIBRARY_PATH:-}"
export PYTHONPATH="$APPDIR/usr/share/mcu-maker/prebuilt/python_libs:${PYTHONPATH:-}"

DATA="${XDG_DATA_HOME:-$HOME/.local/share}/mcu-maker"
mkdir -p "$DATA/artifacts"
if [ -d "$APPDIR/usr/share/mcu-maker/prebuilt/artifacts" ]; then
    for f in "$APPDIR/usr/share/mcu-maker/prebuilt/artifacts/"*.json; do
        [ -f "$f" ] && cp -n "$f" "$DATA/artifacts/" 2>/dev/null || true
    done
fi
ln -sfn "$APPDIR/usr/share/mcu-maker/frontend" "$DATA/frontend"
ln -sfn "$APPDIR/usr/share/mcu-maker/prebuilt" "$DATA/prebuilt"
[ -d "$APPDIR/usr/share/mcu-maker/sdk" ] && ln -sfn "$APPDIR/usr/share/mcu-maker/sdk" "$DATA/sdk"
[ -f "$APPDIR/usr/share/mcu-maker/README.md" ] && ln -sfn "$APPDIR/usr/share/mcu-maker/README.md" "$DATA/README.md"
[ -f "$APPDIR/usr/share/mcu-maker/MANUAL_PROYECTO_V1.md" ] && ln -sfn "$APPDIR/usr/share/mcu-maker/MANUAL_PROYECTO_V1.md" "$DATA/MANUAL_PROYECTO_V1.md"

cd "$DATA" || exit 1

USE_SERVER=0
for arg in "$@"; do
    case "$arg" in
        --server|--headless|--port*|-p*)
            USE_SERVER=1
            ;;
    esac
done

if [ -z "${DISPLAY:-}" ] && [ -z "${WAYLAND_DISPLAY:-}" ]; then
    USE_SERVER=1
fi

if [ "$USE_SERVER" -eq 1 ]; then
    ARGS=""
    for a in "$@"; do
        if [ "$a" != "--server" ] && [ "$a" != "--headless" ]; then
            ARGS="$ARGS \"$a\""
        fi
    done
    eval exec "\"$APPDIR/usr/bin/mcu-maker-server\"" --dist "\"$APPDIR/usr/share/mcu-maker/frontend/dist\"" $ARGS
else
    exec "$APPDIR/usr/bin/mcu-maker-launcher" "$@"
fi
EOF
chmod 0755 "$APPDIR/AppRun"

# 4. Descargar appimagetool si no existe
echo "[4/5] Verificando herramienta appimagetool..."
mkdir -p "$ROOT/prebuilt"
if [ ! -x "$APPIMAGETOOL" ]; then
  echo "Descargando appimagetool..."
  curl -fsSL -o "$APPIMAGETOOL" "https://github.com/AppImage/AppImageKit/releases/download/continuous/appimagetool-x86_64.AppImage"
  chmod +x "$APPIMAGETOOL"
fi

# 5. Generar AppImage
echo "[5/5] Empaquetando AppImage..."
mkdir -p "$DIST_DIR"
OUT="$DIST_DIR/${APP_NAME}-${VERSION}-x86_64.AppImage"
rm -f "$OUT"

export ARCH="x86_64"
if ! "$APPIMAGETOOL" "$APPDIR" "$OUT" 2>/dev/null; then
  # Fallback si FUSE no está disponible en el entorno del host
  "$APPIMAGETOOL" --appimage-extract-and-run "$APPDIR" "$OUT"
fi

chmod +x "$OUT"
rm -rf "$APPDIR"

echo
echo "==================================================================="
echo "[OK] AppImage generado exitosamente:"
echo "     $OUT"
echo "     Ejecutar: chmod +x \"$OUT\" && \"$OUT\""
echo "==================================================================="
