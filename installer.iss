; Script de Inno Setup 6 para MCU Maker
; Genera el instalador oficial de Windows (Full Offline por defecto, o Lite con /DBUNDLE_CORES=0).

#define MyAppName "MCU Maker"
#define MyAppVersion "1.4.0"
#define MyAppPublisher "Walther Curo De La Cruz"
#define MyAppURL "https://github.com/walthercurodelacruz/MCU-MAKER"
#define MyAppExeName "mcu-maker-launcher.exe"
#define MyAppCopyright "MCU Maker - Un proyecto basado en Velxio.dev con Backend 100% en Rust. Desarrollador: Walther Curo De La Cruz"
#define MyAppComments "MCU Maker - Un proyecto basado en Velxio.dev con Backend 100% en Rust. Desarrollador: Walther Curo De La Cruz"

; Por defecto incluye los compiladores offline de todas las placas (AVR, ATtiny, RP2040/Pico, ESP32/S3/C3).
; Pase /DBUNDLE_CORES=0 a ISCC.exe para generar la edicion ligera.
#ifndef BUNDLE_CORES
  #define BUNDLE_CORES "1"
#endif

[Setup]
AppId={{C6D2B149-9A08-4B33-A227-E9461148722A}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
AppCopyright={#MyAppCopyright}
AppComments={#MyAppComments}
VersionInfoDescription=MCU Maker — Plataforma Abierta de Simulación de Microcontroladores
VersionInfoProductName=MCU Maker
VersionInfoCompany=Walther Curo De La Cruz
VersionInfoCopyright={#MyAppCopyright}
VersionInfoVersion={#MyAppVersion}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=LICENSE
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

; Modo no-elevado por defecto (permite instalar en computadoras de alumnos sin clave de administrador)
; Si se ejecuta como Administrador o el usuario lo elige, se instala para todos los usuarios.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

OutputDir=dist-installer
#if Str(BUNDLE_CORES) == "1"
OutputBaseFilename=MCU-Maker-Setup-v{#MyAppVersion}-Full-Offline
#else
OutputBaseFilename=MCU-Maker-Setup-v{#MyAppVersion}
#endif
SetupIconFile=frontend\public\favicon.ico
; Proceso LZMA2 separado y multihilo para evitar limite 32-bit de ISCC y acelerar la compresion de toolchains
Compression=lzma2/fast
SolidCompression=yes
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=4
LZMADictionarySize=32768
WizardStyle=modern

; Desinstalador limpio
UninstallDisplayIcon={app}\mcu-maker.ico
UninstallDisplayName={#MyAppName}
ChangesAssociations=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
; Binarios compilados en Rust nativo (Release)
Source: "rust\target\release\mcu-maker-launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "rust\target\release\mcu-maker-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "rust\target\release\mcu-maker-worker.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "rust\target\release\mcu-maker-ide-bridge.exe"; DestDir: "{app}"; Flags: ignoreversion

; Icono oficial de la aplicacion
Source: "frontend\public\favicon.ico"; DestDir: "{app}"; DestName: "mcu-maker.ico"; Flags: ignoreversion

; Motor de ejecucion QEMU Xtensa/STM32/RISC-V (DLLs, ROMs y dependencias MinGW)
Source: "prebuilt\qemu_runtime\*"; DestDir: "{app}\prebuilt\qemu_runtime"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

; Herramienta de compilacion Arduino CLI integrada
Source: "prebuilt\arduino-cli\*"; DestDir: "{app}\prebuilt\arduino-cli"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

#if Str(BUNDLE_CORES) == "1"
; Compiladores y cores offline pre-instalados (Arduino AVR, ATtinyCore, RP2040/Pico, ESP32/S3/C3)
; Se instalan en una ruta corta dedicada (%LOCALAPPDATA%\mcu-a15 o C:\ProgramData\MCU-Maker\a15)
; para evitar el limite MAX_PATH (260 caracteres) de Windows al compilar ESP32/S3/C3.
Source: "prebuilt\arduino-data\*"; DestDir: "{code:GetArduinoDataDir}"; Excludes: "staging\*,tmp\*"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

; Cache precompilada de ejemplos (si existe) y SDK de chips personalizados
Source: "prebuilt\artifacts\*"; DestDir: "{app}\prebuilt\artifacts"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "sdk\*"; DestDir: "{app}\sdk"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

; Interfaz Web y simulador SPA precompilado (incluye firmwares MicroPython embebidos)
Source: "frontend\dist\*"; DestDir: "{app}\frontend\dist"; Flags: ignoreversion recursesubdirs createallsubdirs

; Licencias y documentacion de atribucion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "MANUAL_PROYECTO_V1.md"; DestDir: "{app}"; Flags: ignoreversion

[Dirs]
Name: "{app}\artifacts"; Permissions: users-full
#if Str(BUNDLE_CORES) == "1"
Name: "{code:GetArduinoDataDir}"; Permissions: users-full
#endif

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\mcu-maker.ico"; Comment: "MCU Maker — Plataforma Abierta de Simulación de Microcontroladores"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\mcu-maker.ico"; Tasks: desktopicon; Comment: "MCU Maker — Plataforma Abierta de Simulación de Microcontroladores"

[Registry]
; Asociacion oficial de la extension .mcum (Proyecto de MCU Maker)
Root: HKA; Subkey: "Software\Classes\.mcum"; ValueType: string; ValueName: ""; ValueData: "MCUMaker.Project"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mcum"; ValueType: string; ValueName: "Content Type"; ValueData: "application/x-mcu-maker+json"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\MCUMaker.Project"; ValueType: string; ValueName: ""; ValueData: "Proyecto de MCU Maker (.mcum)"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\MCUMaker.Project\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\mcu-maker.ico,0"
Root: HKA; Subkey: "Software\Classes\MCUMaker.Project\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"""

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
#if Str(BUNDLE_CORES) == "1"
function GetArduinoDataDir(Param: String): String;
begin
  if IsAdminInstallMode then
    Result := ExpandConstant('{commonappdata}\MCU-Maker\a15')
  else
    Result := ExpandConstant('{localappdata}\mcu-a15');
end;
#endif

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Exec('taskkill.exe', '/F /IM mcu-maker-launcher.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM mcu-maker-server.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM mcu-maker-worker.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM mcu-maker-ide-bridge.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
