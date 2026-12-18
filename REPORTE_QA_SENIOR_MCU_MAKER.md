# Reporte de Auditoría y Cierre de Plan de Acción QA — MCU Maker v1.4.0

**Fecha de Cierre QA:** 17 de diciembre de 2026  
**Repositorio:** `https://github.com/walthercurodelacruz/MCU-MAKER.git`  
**Rama Activa de Trabajo:** `Team_Windows` (trazabilidad preservada; 100 % compatible con `Team_Linux`)  
**Versión Objetivo Consolidada:** **`v1.4.0` (`V1.4`)**  
**Dictamen Final QA:** ✅ **APROBADO AL 100 % (`scripts/qa-local.ps1` → `EXIT_CODE = 0`)**

---

## 1. Resumen de Cierre del Plan de Acción QA (`v1.3.0` → `v1.4.0`)

Todos los hallazgos prioritarios detectados en la auditoría inicial fueron corregidos y verificados empíricamente sobre la rama `Team_Windows`, respetando de forma estricta las fronteras de plataforma de `Team_Linux`.

> [!TIP]
> **Garantía de Compatibilidad con `Team_Linux`:** Se conservaron intactas las dependencias `[target.'cfg(not(windows))'.dependencies]` (`serialport` con `libudev`, `reqwest` con `rustls-tls`, `libc`), las rutas `/opt/mcu-maker`, los permisos ejecutables `100755` en el índice de Git y los finales de línea `LF` (`hasCR = False`) en todos los scripts `.sh`. Además, se corrigió proactivamente un `collapsible_if` dentro de `#[cfg(unix)] fn spawn_pty_worker` para evitar que `Team_Linux` encuentre errores de Clippy al compilar en Ubuntu/Fedora.

| Código QA | Categoría | Estado Anterior (`v1.3.0`) | Estado Actual (`v1.4.0`) | Evidencia de Verificación |
| :--- | :--- | :---: | :---: | :--- |
| **`QA-SEC-005`** | Seguridad LAN / CORS | ⚠️ Riesgo Alto | ✅ **CERRADO** | Middleware loopback + `AllowOrigin::predicate` en [main.rs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/rust/crates/mcu-maker-server/src/main.rs#L115-L386) + 2 nuevos unit tests PASS |
| **`QA-CORE-007`** | Gate `cargo clippy -D warnings` | ❌ 5 errores | ✅ **CERRADO** | `cargo clippy --workspace --all-targets -- -D warnings` → **0 errores, 0 warnings** |
| **`QA-CORE-008`** | Nomenclatura test canónico | ⚠️ Desfasado | ✅ **CERRADO** | Renombrado a `test_compile_all_9_canonical_boards` en [arduino_cli.rs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/rust/crates/mcu-maker-server/src/services/arduino_cli.rs#L1651) |
| **`QA-FE-004`** | Contrato `serialBridgeService` | ⚠️ Hardcode / Sin tests | ✅ **CERRADO** | `getApiBase()` HTTP/WS en [serialBridgeService.ts](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/frontend/src/services/serialBridgeService.ts#L71-L149), `0` warnings ESLint y nuevos tests en [services-api-contract.test.ts](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/frontend/src/__tests__/services-api-contract.test.ts#L88-L176) |
| **`QA-CAT-002`** | Cobertura Galería 9 Placas | ⚠️ 3 placas en `0` | ✅ **CERRADO** | [board-kinds-coverage.test.ts](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/frontend/src/__tests__/board-kinds-coverage.test.ts#L19-L80) valida `exampleProjects` completo (`esp32-c3=16, esp32-s3=5, attiny85=4`) |
| **`QA-QA-002`** | Higiene Git en `build:docker` | ⚠️ 158+ archivos sucios | ✅ **CERRADO** | `writeTextIfChanged` en [generate-component-svgs.cjs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/scripts/generate-component-svgs.cjs#L20-L34) y [generate-sitemap.mjs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/frontend/scripts/generate-sitemap.mjs#L131-L136) → **0 archivos sucios** tras `qa-local.ps1` |
| **`QA-VSC-003`** | Extensión VS Code (`AGPLv3`) | ❌ Paywall / `MIT` | ✅ **CERRADO** | Alineada a `1.4.0`, `AGPL-3.0-only`, 100 % offline sin paywall en [package.json](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/vscode-extension/package.json#L1-L13) y [extension.ts](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/vscode-extension/src/extension.ts#L1-L80); `LicenseService.ts` eliminado |
| **`QA-DOC-001`** | Consistencia Documental `v1.4.0` | ⚠️ Mezcla `1.2.0`/`1.3.0` | ✅ **CERRADO** | Sincronizados [README.md](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/README.md), [MANUAL_PROYECTO_V1.md](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/MANUAL_PROYECTO_V1.md), [README_RUST.md](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/README_RUST.md), [LINUX.md](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/docs/LINUX.md) y [QA_TRACEABILITY.md](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/docs/QA_TRACEABILITY.md) |
| **`QA-PERF-001`** | Aceleración Post-Warmup | ❌ `28s–85s` en 1.er uso | ✅ **CERRADO** | `9 ms` en proyecto inicial (`DEFAULT_EDITOR_SKETCH`), `17.2 s` vs `84.7 s` (`~5x` más rápido) en multiarchivo ESP32, `core.a` blindado en [arduino_cli.rs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/rust/crates/mcu-maker-server/src/services/arduino_cli.rs#L220-L345), [warmup.rs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/rust/crates/mcu-maker-server/src/services/warmup.rs#L17-L176) y [compilation.ts](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/frontend/src/services/compilation.ts#L148-L166) |

---

## 2. Resultados de la Suite Unificada `.\scripts\qa-local.ps1` en `v1.4.0`

```mermaid
flowchart LR
    A["Rust Workspace v1.4.0 (check + clippy + 30 unit tests)"] --> B["Frontend v1.4.0 (133 tests canónicos + Vite SSR build)"]
    B --> C["Circuit Sandbox (32 suites / 244 tests SPICE + AVR)"]
    C --> D["VS Code Extension v1.4.0 (tsc --noEmit + esbuild)"]
    D --> E["RESULTADO QA LOCAL: 100% PASS (EXIT=0)"]
```

| Paso de `qa-local.ps1` | Resultado | Detalle |
| :--- | :---: | :--- |
| `Rust: cargo check --workspace` | ✅ **OK** | 4 crates `v1.4.0` (`mcu-maker-server`, `mcu-maker-launcher`, `mcu-maker-worker`, `mcu-maker-ide-bridge`) |
| `Rust: cargo clippy --workspace --all-targets -- -D warnings` | ✅ **OK** | `0` errores, `0` warnings en binarios y suites de test |
| `Rust: cargo test --workspace` | ✅ **OK** | **30 passed, 0 failed** (`server`: 24, `ide-bridge`: 3, `worker`: 3) |
| `Frontend: Vitest placas canonicas y contratos API` | ✅ **OK** | **11 suites / 133 tests passed** (incluye nuevos contratos `serial-bridge` y cobertura de las 9 placas) |
| `Frontend: Vite production build (build:docker)` | ✅ **OK** | Build SPA + `291` páginas SSR prerenderizadas, dejando `frontend/public/` sin cambios espurios |
| `Circuit Sandbox: Vitest suite (test/test_circuit)` | ✅ **OK** | **32 suites / 244 tests passed** (`ngspice-WASM` + `avr8js` co-simulación mixta) |
| `VS Code Extension: TypeScript check & Bundle` | ✅ **OK** | `tsc --noEmit` (`EXIT=0`) + `dist/extension.js` (`94.2 kB`) |

---

## 3. Detalle Técnico de Seguridad (`QA-SEC-005`)

En [main.rs](file:///c:/Users/WALTHER/Desktop/Git_Repos/MCU-MAKER/rust/crates/mcu-maker-server/src/main.rs#L244-L386) se implementó una política de seguridad en dos capas pensada para laboratorios educativos con Wi-Fi compartida:

1. **Aislamiento Loopback de Endpoints Administrativos del Host (`requires_loopback_admin`):**  
   Las rutas `/api/flash/*`, `/api/serial-bridge/*`, `/api/libraries/install`, `/api/libraries/uninstall`, `/api/cache/clear`, `/api/warmup/start`, `/api/warmup/cancel` y `POST /api/config/wifi` exigen IP cliente loopback (`127.0.0.1`, `::1` o IPv4-mapped `::ffff:127.0.0.1`). Cualquier intento desde otra IP de la LAN recibe `403 Forbidden` JSON *(configurable mediante `MCU_MAKER_ALLOW_REMOTE_ADMIN=1` si un administrador lo requiere explícitamente)*.
2. **Protección CSRF Cross-Origin (`is_trusted_origin` + `AllowOrigin::predicate`):**  
   Reemplaza `CorsLayer::allow_origin(Any)`. Permite clientes locales sin `Origin` (`mcu-maker-launcher`, `mcu-maker-ide-bridge`), orígenes locales (`localhost`, `127.0.0.1`, `[::1]`), esquemas de escritorio (`vscode-webview://`, `tauri://`, `app://`) y acceso same-host al Web IDE, bloqueando peticiones cross-origin desde sitios web externos (`403 Forbidden`). Las rutas de la **Pasarela IoT LAN** (`/iot/*`, `/gateway/*`, `/api/gateway/*`) permanecen abiertas para dispositivos móviles en la red local.

---

## 4. Próximos Pasos Sugeridos de Git / Release en `Team_Windows`

1. Revisar `git diff` y registrar el commit en `Team_Windows` (por ejemplo: `release(v1.4.0): plan de accion QA, seguridad loopback/CORS, fix clippy y alineacion integral`).
2. *(Opcional)* Ejecutar `.\build-installer.bat` para empaquetar `dist-installer\MCU-Maker-Setup-v1.4.0-Full-Offline.exe` con los nuevos binarios Release `v1.4.0`.
3. Subir `Team_Windows` (`git push origin Team_Windows`) y abrir el Pull Request hacia `main`; cuando `Team_Linux` retome actividades, bastará con que hagan `git merge origin/main` en su rama `Team_Linux` para heredar `v1.4.0` sin conflictos ni roturas en Linux.
