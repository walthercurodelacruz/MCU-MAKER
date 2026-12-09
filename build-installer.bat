@echo off
setlocal enabledelayedexpansion
title Creador de Instalador de Windows - MCU Maker

set "BUNDLE_CORES=1"
set "REBUILD=0"
set "NO_PAUSE=0"
set "PREPARE_ARGS="

:parse_args
if "%~1"=="" goto args_done
if /i "%~1"=="--lite" set "BUNDLE_CORES=0"
if /i "%~1"=="--offline" set "BUNDLE_CORES=1"
if /i "%~1"=="--rebuild" set "REBUILD=1"
if /i "%~1"=="--no-pause" set "NO_PAUSE=1"
if /i "%~1"=="--no-prune" set "PREPARE_ARGS=!PREPARE_ARGS! -NoPrune"
if /i "%~1"=="--skip-verify" set "PREPARE_ARGS=!PREPARE_ARGS! -SkipVerify"
shift
goto parse_args
:args_done

echo ===================================================================
if "%BUNDLE_CORES%"=="1" (
    echo     CREADOR DE INSTALADOR FULL OFFLINE MCU MAKER [WINDOWS]
) else (
    echo     CREADOR DE INSTALADOR LIGERO MCU MAKER [WINDOWS]
)
echo ===================================================================
echo/

set "SCRIPT_DIR=%~dp0"
cd /d "%SCRIPT_DIR%"

:: 1. Buscar compilador Inno Setup (ISCC.exe)
set "ISCC="
if exist "%LocalAppData%\Programs\Inno Setup 6\ISCC.exe" set "ISCC=%LocalAppData%\Programs\Inno Setup 6\ISCC.exe"
if "%ISCC%"=="" if exist "C:\Program Files\Inno Setup 6\ISCC.exe" set "ISCC=C:\Program Files\Inno Setup 6\ISCC.exe"
if "%ISCC%"=="" if exist "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" set "ISCC=C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
if "%ISCC%"=="" for /f "delims=" %%I in ('where iscc 2^>nul') do set "ISCC=%%I"

if "%ISCC%"=="" (
    echo [ERROR] No se encontro Inno Setup [ISCC.exe].
    echo Por favor instale Inno Setup 6 ejecutando:
    echo     winget install JRSoftware.InnoSetup --silent
    echo/
    if "%NO_PAUSE%"=="0" pause
    exit /b 1
)

echo [OK] Compilador Inno Setup encontrado en:
echo      "%ISCC%"
echo/

:: 2. Verificar binarios Rust compilados
echo [1/4] Verificando binarios nativos de Rust (Release)...
set "NEED_RUST=0"
if "%REBUILD%"=="1" set "NEED_RUST=1"
if not exist "rust\target\release\mcu-maker-launcher.exe" set "NEED_RUST=1"
if not exist "rust\target\release\mcu-maker-server.exe" set "NEED_RUST=1"
if not exist "rust\target\release\mcu-maker-worker.exe" set "NEED_RUST=1"
if not exist "rust\target\release\mcu-maker-ide-bridge.exe" set "NEED_RUST=1"
if "%NEED_RUST%"=="1" (
    echo Compilando suite Rust en modo release...
    cargo build --manifest-path "rust\Cargo.toml" --release
    if errorlevel 1 (
        echo [ERROR] Fallo la compilacion de Rust.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
)

:: 3. Verificar frontend precompilado
echo [2/4] Verificando compilacion de interfaz web (frontend\dist)...
if not exist "frontend\node_modules" (
    echo Instalando dependencias del frontend...
    pushd "%SCRIPT_DIR%frontend"
    call npm.cmd install --legacy-peer-deps
    if errorlevel 1 (
        popd
        echo [ERROR] Fallo npm install del frontend.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
    popd
)
if "%REBUILD%"=="1" (
    if exist "frontend\dist" rmdir /s /q "frontend\dist"
)
if not exist "frontend\dist\index.html" (
    echo Compilando frontend...
    pushd "%SCRIPT_DIR%frontend"
    call npm.cmd run build:docker
    if errorlevel 1 (
        popd
        echo [ERROR] Fallo la compilacion del frontend.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
    popd
)

:: 4. Asegurar QEMU runtime, Arduino CLI y (en modo Full Offline) todos los compiladores de placas
echo [3/4] Verificando runtime QEMU, Arduino CLI y toolchains de placas...
if not exist "prebuilt\qemu_runtime" mkdir "prebuilt\qemu_runtime"
if not exist "prebuilt\arduino-cli" mkdir "prebuilt\arduino-cli"
if not exist "prebuilt\qemu_runtime\libqemu-xtensa.dll" (
    echo [INFO] Descargando runtime QEMU y Arduino CLI para Windows...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%scripts\download-qemu-runtime.ps1"
    if errorlevel 1 (
        echo [ERROR] Fallo la descarga de QEMU runtime / Arduino CLI.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
) else if not exist "prebuilt\arduino-cli\arduino-cli.exe" (
    echo [INFO] Descargando Arduino CLI para Windows...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%scripts\download-qemu-runtime.ps1"
    if errorlevel 1 (
        echo [ERROR] Fallo la descarga de Arduino CLI.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
)

if "%BUNDLE_CORES%"=="1" (
    echo [INFO] Preparando compiladores offline para las 9 placas [AVR, ATtiny85, RP2040/Pico, ESP32/S3/C3]...
    powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%scripts\prepare-offline-cores.ps1" %PREPARE_ARGS%
    if errorlevel 1 (
        echo [ERROR] Fallo la preparacion de compiladores offline.
        if "%NO_PAUSE%"=="0" pause
        exit /b 1
    )
)

:: 5. Compilar instalador
echo [4/4] Compilando instalador de Windows (Inno Setup)...
if not exist "dist-installer" mkdir "dist-installer"

"%ISCC%" /DBUNDLE_CORES=%BUNDLE_CORES% "installer.iss"
if errorlevel 1 (
    echo/
    echo [ERROR] Fallo la compilacion del instalador.
    if "%NO_PAUSE%"=="0" pause
    exit /b 1
)

echo/
echo ===================================================================
echo  [EXITO] Instalador generado exitosamente en:
echo  %SCRIPT_DIR%dist-installer\
echo ===================================================================
echo/
if "%NO_PAUSE%"=="0" pause
