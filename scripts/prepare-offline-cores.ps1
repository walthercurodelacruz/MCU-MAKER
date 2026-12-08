<#
.SYNOPSIS
  Aprovisiona un directorio portable y 100% offline (`prebuilt\arduino-data`) con
  los 4 cores oficiales de Arduino CLI para las 9 placas soportadas por MCU Maker:
    - arduino:avr         (Arduino Uno, Nano, Mega 2560)
    - ATTinyCore:avr      (ATtiny85)
    - esp32:esp32@2.0.17  (ESP32, ESP32-S3, ESP32-C3)
    - rp2040:rp2040       (Raspberry Pi Pico, Raspberry Pi Pico W)

.DESCRIPTION
  Instala los toolchains de compilación en una carpeta aislada dentro de
  `prebuilt\arduino-data` sin hardcodear rutas absolutas en `arduino-cli.yaml`,
  limpia archivos temporales/staging y verifica compilación real de las 9 placas.

.PARAMETER Force
  Reinstala aunque los cores ya aparezcan instalados.

.PARAMETER NoPrune
  No elimina herramientas no usadas en simulación (GDB, OpenOCD, ESP32-S2).

.PARAMETER SkipVerify
  Omite la prueba de compilación de las 9 placas al finalizar.
#>
param(
  [switch]$Force,
  [switch]$NoPrune,
  [switch]$SkipVerify
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

$CliExe = Join-Path $Root "prebuilt\arduino-cli\arduino-cli.exe"
$QemuDll = Join-Path $Root "prebuilt\qemu_runtime\libqemu-xtensa.dll"
$DataDir = Join-Path $Root "prebuilt\arduino-data"
$StagingDir = Join-Path $DataDir "staging"
$ConfigYaml = Join-Path $DataDir "arduino-cli.yaml"

$AdditionalUrls = "https://espressif.github.io/arduino-esp32/package_esp32_index.json,https://github.com/earlephilhower/arduino-pico/releases/download/global/package_rp2040_index.json,http://drazzy.com/package_drazzy.com_index.json"

$CoreSpecs = @(
  @{ Id = "arduino:avr";    Spec = "arduino:avr";        Label = "Arduino AVR (Uno / Nano / Mega)" },
  @{ Id = "ATTinyCore:avr"; Spec = "ATTinyCore:avr";     Label = "ATtinyCore (ATtiny85)" },
  @{ Id = "esp32:esp32";    Spec = "esp32:esp32@2.0.17"; Label = "ESP32 v2.0.17 (ESP32 / S3 / C3)" },
  @{ Id = "rp2040:rp2040";  Spec = "rp2040:rp2040";      Label = "Raspberry Pi Pico (RP2040 / Pico W)" }
)

Write-Host "===================================================================" -ForegroundColor Cyan
Write-Host "   MCU MAKER - APROVISIONADOR DE COMPILADORES OFFLINE (WINDOWS)" -ForegroundColor Cyan
Write-Host "===================================================================" -ForegroundColor Cyan

# 1. Asegurar arduino-cli.exe y runtime QEMU
if (-not (Test-Path $CliExe) -or -not (Test-Path $QemuDll)) {
  Write-Host "--> Descargando Arduino CLI y runtime QEMU para Windows..."
  & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "download-qemu-runtime.ps1")
  if ($LASTEXITCODE -ne 0) {
    throw "Fallo la descarga de Arduino CLI / QEMU runtime."
  }
}

New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $StagingDir "packages") | Out-Null

# 2. Escribir arduino-cli.yaml portable (sin rutas absolutas)
$YamlContent = @"
board_manager:
  additional_urls:
    - https://espressif.github.io/arduino-esp32/package_esp32_index.json
    - https://github.com/earlephilhower/arduino-pico/releases/download/global/package_rp2040_index.json
    - http://drazzy.com/package_drazzy.com_index.json
"@
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText($ConfigYaml, $YamlContent, $Utf8NoBom)

# Configurar variables de entorno aisladas para arduino-cli
$env:ARDUINO_DIRECTORIES_DATA = $DataDir
$env:ARDUINO_DIRECTORIES_DOWNLOADS = $StagingDir

# 3. Consultar cores actualmente instalados en prebuilt\arduino-data
$InstalledList = ""
try {
  $InstalledList = (& $CliExe --config-file $ConfigYaml core list 2>$null | Out-String)
} catch {
  $InstalledList = ""
}

$MissingCores = @()
foreach ($c in $CoreSpecs) {
  if ($Force -or ($InstalledList -notmatch [regex]::Escape($c.Id))) {
    $MissingCores += $c
  } else {
    Write-Host "  [OK] $($c.Label) ya instalado." -ForegroundColor Green
  }
}

if ($MissingCores.Count -gt 0) {
  # Aprovechar cache local de descargas (%LOCALAPPDATA%\Arduino15\staging\packages) si existe
  $LocalStaging = Join-Path $env:LOCALAPPDATA "Arduino15\staging\packages"
  if (Test-Path $LocalStaging) {
    $cachedArchives = Get-ChildItem -Path $LocalStaging -File -ErrorAction SilentlyContinue
    if ($cachedArchives) {
      Write-Host "--> Reutilizando $($cachedArchives.Count) archivos ya descargados desde $LocalStaging..." -ForegroundColor DarkCyan
      foreach ($f in $cachedArchives) {
        $dest = Join-Path (Join-Path $StagingDir "packages") $f.Name
        if (-not (Test-Path $dest)) {
          Copy-Item -Path $f.FullName -Destination $dest -Force
        }
      }
    }
  }

  Write-Host "`n--> Actualizando indices de plataformas..." -ForegroundColor Cyan
  & $CliExe --config-file $ConfigYaml core update-index --additional-urls $AdditionalUrls
  if ($LASTEXITCODE -ne 0) {
    throw "Fallo arduino-cli core update-index."
  }

  foreach ($c in $MissingCores) {
    Write-Host "`n--> Instalando $($c.Label) [$($c.Spec)]..." -ForegroundColor Cyan
    & $CliExe --config-file $ConfigYaml core install $c.Spec --additional-urls $AdditionalUrls
    if ($LASTEXITCODE -ne 0) {
      throw "Fallo la instalacion de $($c.Spec)."
    }
  }
}

# 5. Limpiar staging/ y tmp/ (archivos comprimidos temporales no necesarios en runtime)
Write-Host "`n--> Limpiando archivos temporales de descarga (staging/ y tmp/)..." -ForegroundColor Cyan
foreach ($cleanup in @($StagingDir, (Join-Path $DataDir "tmp"))) {
  if (Test-Path $cleanup) {
    Remove-Item -Path $cleanup -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# 6. Poda opcional de binarios de depuracion fisica / placas no soportadas para reducir el peso del instalador
if (-not $NoPrune) {
  Write-Host "--> Podando herramientas no usadas en simulacion (GDB / OpenOCD / ESP32-S2 / RP2350-RISCV)..." -ForegroundColor Cyan
  $PruneTargets = @(
    "packages\esp32\tools\riscv32-esp-elf-gdb",
    "packages\esp32\tools\xtensa-esp-elf-gdb",
    "packages\esp32\tools\openocd-esp32",
    "packages\esp32\tools\xtensa-esp32s2-elf-gcc",
    "packages\esp32\hardware\esp32\2.0.17\tools\sdk\esp32s2",
    "packages\rp2040\tools\pqt-openocd",
    "packages\rp2040\tools\pqt-gcc-riscv"
  )
  foreach ($rel in $PruneTargets) {
    $full = Join-Path $DataDir $rel
    if (Test-Path $full) {
      $sz = (Get-ChildItem $full -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
      Remove-Item -Path $full -Recurse -Force -ErrorAction SilentlyContinue
      Write-Host ("    - Eliminado {0} ({1:N1} MB ahorrados)" -f $rel, ($sz / 1MB)) -ForegroundColor DarkGray
    }
  }

  # Eliminar ports no-RP2040 dentro de pico-sdk\lib\btstack\port (stm32, renesas, zephyr, etc. que ademas superan MAX_PATH)
  $Rp2040Hw = Join-Path $DataDir "packages\rp2040\hardware\rp2040"
  if (Test-Path $Rp2040Hw) {
    Get-ChildItem -Path $Rp2040Hw -Directory -ErrorAction SilentlyContinue | ForEach-Object {
      $btPort = Join-Path $_.FullName "pico-sdk\lib\btstack\port"
      if (Test-Path $btPort) {
        $saved = 0
        Get-ChildItem -Path $btPort -Directory -ErrorAction SilentlyContinue | Where-Object {
          $_.Name -notmatch '^(arduino|rp2040)'
        } | ForEach-Object {
          $saved += (Get-ChildItem $_.FullName -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
          cmd /c rmdir /s /q "\\?\$($_.FullName)" 2>$null
        }
        if ($saved -gt 0) {
          Write-Host ("    - Eliminados ports btstack no-RP2040 ({0:N1} MB ahorrados)" -f ($saved / 1MB)) -ForegroundColor DarkGray
        }
      }
    }
  }
}

# 7. Verificacion de compilacion offline para las 9 placas canonicas
if (-not $SkipVerify) {
  Write-Host "`n--> Verificando compilacion OFFLINE de las 9 placas soportadas..." -ForegroundColor Cyan
  $Boards = @(
    @{ Name = "Arduino Uno";        Fqbn = "arduino:avr:uno" },
    @{ Name = "Arduino Nano";       Fqbn = "arduino:avr:nano:cpu=atmega328" },
    @{ Name = "Arduino Mega 2560";  Fqbn = "arduino:avr:mega" },
    @{ Name = "ATtiny85";           Fqbn = "ATTinyCore:avr:attinyx5:chip=85,clock=16pll" },
    @{ Name = "Raspberry Pi Pico";  Fqbn = "rp2040:rp2040:rpipico" },
    @{ Name = "Raspberry Pi Pico W";Fqbn = "rp2040:rp2040:rpipicow" },
    @{ Name = "ESP32 DevKit";       Fqbn = "esp32:esp32:esp32:FlashMode=dio" },
    @{ Name = "ESP32-S3 DevKit";    Fqbn = "esp32:esp32:esp32s3:FlashMode=dio" },
    @{ Name = "ESP32-C3 DevKit";    Fqbn = "esp32:esp32:esp32c3:FlashMode=dio" }
  )

  # Si el repo esta en una ruta larga (> 50 chars), usar unidad temporal subst durante la verificacion
  # (en la PC del usuario el instalador ubica los cores en una ruta corta dedicada: %LOCALAPPDATA%\mcu-a15 o C:\ProgramData\MCU-Maker\a15)
  $VerifyDataDir = $DataDir
  $VerifyCfg = $ConfigYaml
  $SubstDrive = $null
  if ($DataDir.Length -gt 50) {
    foreach ($letter in @("X","Y","Z","W","V","U","T","M")) {
      if (-not (Test-Path "${letter}:\")) {
        $SubstDrive = "${letter}:"
        & subst $SubstDrive $DataDir
        if ($LASTEXITCODE -eq 0) {
          $VerifyDataDir = "${SubstDrive}\"
          $VerifyCfg = "${SubstDrive}\arduino-cli.yaml"
          Write-Host "    (Usando unidad temporal $SubstDrive para validar desde ruta corta de Windows)" -ForegroundColor DarkGray
          break
        } else {
          $SubstDrive = $null
        }
      }
    }
  }
  $env:ARDUINO_DIRECTORIES_DATA = $VerifyDataDir

  $VerifyRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("mcu-maker-offline-verify-" + [System.Guid]::NewGuid().ToString("N"))
  $SketchDir = Join-Path $VerifyRoot "blink_check"
  New-Item -ItemType Directory -Force -Path $SketchDir | Out-Null
  [System.IO.File]::WriteAllText((Join-Path $SketchDir "blink_check.ino"), "void setup() {}`nvoid loop() {}`n", $Utf8NoBom)

  try {
    foreach ($b in $Boards) {
      $OutDir = Join-Path $VerifyRoot ($b.Name -replace '[^a-zA-Z0-9]', '_')
      New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
      Write-Host ("  [TEST] {0,-22} ({1})..." -f $b.Name, $b.Fqbn) -NoNewline
      $sw = [System.Diagnostics.Stopwatch]::StartNew()
      $prevEap = $ErrorActionPreference
      $ErrorActionPreference = "Continue"
      & $CliExe --config-file $VerifyCfg compile --fqbn $b.Fqbn --jobs 0 --output-dir $OutDir $SketchDir > (Join-Path $OutDir "compile.log") 2>&1
      $exitCode = $LASTEXITCODE
      $ErrorActionPreference = $prevEap
      $sw.Stop()
      if ($exitCode -ne 0) {
        Write-Host " FALLO" -ForegroundColor Red
        Get-Content (Join-Path $OutDir "compile.log") | Select-Object -Last 30
        throw "Fallo la compilacion de verificacion para $($b.Name) ($($b.Fqbn))."
      }
      Write-Host (" OK ({0:N1}s)" -f $sw.Elapsed.TotalSeconds) -ForegroundColor Green
    }
  } finally {
    if ($SubstDrive) {
      & subst $SubstDrive /D 2>$null
    }
    $env:ARDUINO_DIRECTORIES_DATA = $DataDir
    Remove-Item -Path $VerifyRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
}

$TotalBytes = (Get-ChildItem $DataDir -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
Write-Host ""
Write-Host "===================================================================" -ForegroundColor Green
Write-Host (" [OK] Compiladores offline listos en: {0}" -f $DataDir) -ForegroundColor Green
Write-Host ("      Tamano descomprimido total: {0:N2} GB" -f ($TotalBytes / 1GB)) -ForegroundColor Green
Write-Host "===================================================================" -ForegroundColor Green
