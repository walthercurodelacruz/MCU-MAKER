use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use axum::{extract::State, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, RwLock};
use tracing::{info, warn};

use super::arduino_cli::{
    active_user_compiles, board_libs_warmed_marker, is_board_core_warmed,
    purge_board_build_cache, ArduinoCLIService, SketchFile,
};
use super::compile::{CompileRequest, CompileService};

/// Default sketch loaded into Monaco Editor on a fresh MCU Maker project (`useEditorStore.ts`).
/// Compiling and caching this exact sketch during warmup makes the user's very first Play click
/// resolve in < 50 ms via SHA-256 artifact hit while also compiling `core/core.a` + platform shims.
pub const DEFAULT_EDITOR_SKETCH: &str = r#"// Arduino Blink & Serial Example
void setup() {
  Serial.begin(9600);
  pinMode(LED_BUILTIN, OUTPUT);
  Serial.println("MCU Maker: Sistema iniciado correctamente");
}

void loop() {
  digitalWrite(LED_BUILTIN, HIGH);
  Serial.println("LED: ENCENDIDO");
  delay(1000);
  digitalWrite(LED_BUILTIN, LOW);
  Serial.println("LED: APAGADO");
  delay(1000);
}"#;

/// Canonical 9 boards ordered from fastest (AVR/ATtiny) to heaviest (RP2040, ESP32)
/// so the first-launch warmup progress bar shows rapid initial progress.
pub const WARMUP_BOARDS: &[(&str, &str)] = &[
    ("Arduino Uno", "arduino:avr:uno"),
    ("Arduino Nano", "arduino:avr:nano:cpu=atmega328"),
    ("Arduino Mega 2560", "arduino:avr:mega"),
    ("ATtiny85", "ATTinyCore:avr:attinyx5:chip=85,clock=16pll"),
    ("Raspberry Pi Pico", "rp2040:rp2040:rpipico"),
    ("Raspberry Pi Pico W", "rp2040:rp2040:rpipicow"),
    ("ESP32 DevKit V1", "esp32:esp32:esp32"),
    ("ESP32-S3 DevKit", "esp32:esp32:esp32s3"),
    ("ESP32-C3 DevKit", "esp32:esp32:esp32c3"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardWarmupItem {
    pub name: String,
    pub fqbn: String,
    /// "pending" | "running" | "done" | "error" | "skipped"
    pub status: String,
    pub elapsed_secs: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarmupStatus {
    /// "idle" | "running" | "done" | "cancelled"
    pub state: String,
    pub completed: usize,
    pub failed: usize,
    pub total: usize,
    pub progress: f32,
    pub current_board: Option<String>,
    pub elapsed_secs: f32,
    pub needs_warmup: bool,
    pub boards: Vec<BoardWarmupItem>,
}

#[derive(Debug, Deserialize, Default)]
pub struct WarmupStartRequest {
    #[serde(default)]
    pub force: bool,
}

#[derive(Clone)]
pub struct WarmupService {
    arduino_cli: Arc<ArduinoCLIService>,
    compile: Arc<CompileService>,
    status: Arc<RwLock<WarmupStatus>>,
    running: Arc<AtomicBool>,
    cancel_tx: Arc<RwLock<Option<watch::Sender<bool>>>>,
    started_at: Arc<RwLock<Option<std::time::Instant>>>,
}

fn recompute_counts(st: &mut WarmupStatus) {
    let completed = st.boards.iter().filter(|b| b.status == "done").count();
    let failed = st.boards.iter().filter(|b| b.status == "error").count();
    st.completed = completed;
    st.failed = failed;
    st.progress = if st.total == 0 {
        1.0
    } else {
        ((completed + failed) as f32 / st.total as f32).clamp(0.0, 1.0)
    };
    st.needs_warmup = completed < st.total;
}

impl WarmupService {
    pub fn new(arduino_cli: Arc<ArduinoCLIService>, compile: Arc<CompileService>) -> Self {
        let initial = Self::inspect_initial_status();
        Self {
            arduino_cli,
            compile,
            status: Arc::new(RwLock::new(initial)),
            running: Arc::new(AtomicBool::new(false)),
            cancel_tx: Arc::new(RwLock::new(None)),
            started_at: Arc::new(RwLock::new(None)),
        }
    }

    fn core_libs_warmup_sketch(fqbn: &str) -> Option<&'static str> {
        if fqbn.starts_with("esp32:esp32:") {
            Some(
                "#include <Arduino.h>\n#include <Wire.h>\n#include <SPI.h>\n#include <WiFi.h>\n#include <WebServer.h>\nvoid setup() { Wire.begin(); SPI.begin(); }\nvoid loop() {}\n",
            )
        } else if fqbn.starts_with("arduino:avr:") || fqbn.starts_with("rp2040:rp2040:") {
            Some(
                "#include <Arduino.h>\n#include <Wire.h>\n#include <SPI.h>\nvoid setup() { Wire.begin(); SPI.begin(); }\nvoid loop() {}\n",
            )
        } else {
            None
        }
    }

    async fn wait_until_user_idle() {
        while active_user_compiles() > 0 {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// Low-priority idle background seeder: ensures all already-warmed boards have
    /// `DEFAULT_EDITOR_SKETCH` pre-cached in `artifacts/` (< 50 ms instant first launch)
    /// and precompiles standard core libraries (`Wire`, `SPI`, `WiFi`, `WebServer`) into
    /// `build/libraries/` whenever no user compilation is running.
    pub fn spawn_idle_accelerator(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Self::seed_default_artifacts_and_core_libs(
                this.arduino_cli.clone(),
                this.compile.clone(),
                this.running.clone(),
            )
            .await;
        });
    }

    async fn seed_default_artifacts_and_core_libs(
        cli: Arc<ArduinoCLIService>,
        compile: Arc<CompileService>,
        warmup_running: Arc<AtomicBool>,
    ) {
        let default_files = vec![SketchFile {
            name: "sketch.ino".to_string(),
            content: DEFAULT_EDITOR_SKETCH.to_string(),
        }];

        // Pass 1: Ensure DEFAULT_EDITOR_SKETCH SHA-256 artifact exists for every already-warmed board
        for (name, fqbn) in WARMUP_BOARDS {
            while warmup_running.load(Ordering::Relaxed) || active_user_compiles() > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            if !is_board_core_warmed(fqbn) {
                continue;
            }
            if !compile.is_request_cached(&default_files, fqbn).await {
                info!("Idle accelerator: caching default starter artifact for {}...", name);
                let _ = compile
                    .execute_compile(CompileRequest {
                        files: Some(default_files.clone()),
                        board: Some((*fqbn).to_string()),
                        initiated_by: Some("warmup".to_string()),
                        ..Default::default()
                    })
                    .await;
            }
        }

        // Pass 2: Precompile common built-in core libraries (Wire, SPI, WiFi, WebServer) once per board
        for (name, fqbn) in WARMUP_BOARDS {
            while warmup_running.load(Ordering::Relaxed) || active_user_compiles() > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            if !is_board_core_warmed(fqbn) {
                continue;
            }
            let Some(marker) = board_libs_warmed_marker(fqbn) else {
                continue;
            };
            if marker.is_file() {
                continue;
            }
            let Some(lib_code) = Self::core_libs_warmup_sketch(fqbn) else {
                let _ = std::fs::write(&marker, b"ok");
                continue;
            };
            info!(
                "Idle accelerator: precompiling built-in core libraries for {}...",
                name
            );
            let lib_files = vec![SketchFile {
                name: "sketch.ino".to_string(),
                content: lib_code.to_string(),
            }];
            if let Ok(res) = cli.compile(&lib_files, fqbn).await {
                if res.success {
                    let _ = std::fs::write(&marker, b"ok");
                }
            }
        }
    }

    pub fn inspect_initial_status() -> WarmupStatus {
        let mut boards = Vec::with_capacity(WARMUP_BOARDS.len());
        let mut completed = 0usize;
        for (name, fqbn) in WARMUP_BOARDS {
            let warmed = is_board_core_warmed(fqbn);
            if warmed {
                completed += 1;
            }
            boards.push(BoardWarmupItem {
                name: (*name).to_string(),
                fqbn: (*fqbn).to_string(),
                status: if warmed { "done" } else { "pending" }.to_string(),
                elapsed_secs: None,
                error: None,
            });
        }
        let total = boards.len();
        let needs_warmup = completed < total;
        let state = if needs_warmup { "idle" } else { "done" }.to_string();
        let progress = if total == 0 {
            1.0
        } else {
            completed as f32 / total as f32
        };

        WarmupStatus {
            state,
            completed,
            failed: 0,
            total,
            progress,
            current_board: None,
            elapsed_secs: 0.0,
            needs_warmup,
            boards,
        }
    }

    pub async fn get_status(&self) -> WarmupStatus {
        let mut st = self.status.read().await.clone();
        if st.state == "running" {
            if let Some(t0) = *self.started_at.read().await {
                st.elapsed_secs = t0.elapsed().as_secs_f32();
            }
        } else if st.state == "idle" || st.state == "done" {
            // Refresh disk state when idle so manual cache clears or normal compilations are reflected
            let fresh = Self::inspect_initial_status();
            if st.state == "idle" || fresh.completed != st.completed {
                st = fresh;
            }
        }
        st
    }

    /// Automatically begins non-forced board warmup on server startup when uncompiled boards exist,
    /// unless explicitly disabled via `MCU_MAKER_DISABLE_AUTO_WARMUP=1`.
    pub async fn maybe_auto_start(&self) {
        let disabled = std::env::var("MCU_MAKER_DISABLE_AUTO_WARMUP")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if disabled {
            return;
        }
        if Self::inspect_initial_status().needs_warmup {
            info!("Startup detected uncompiled boards; auto-starting warmup...");
            let _ = self.start(false).await;
        }
    }

    pub async fn start(&self, force: bool) -> WarmupStatus {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return self.status.read().await.clone();
        }

        let overall_start = std::time::Instant::now();
        {
            let mut t0_guard = self.started_at.write().await;
            *t0_guard = Some(overall_start);
        }

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        {
            let mut tx_guard = self.cancel_tx.write().await;
            *tx_guard = Some(cancel_tx);
        }

        // Initialize board list before spawning background task
        {
            let mut st = self.status.write().await;
            let mut boards = Vec::with_capacity(WARMUP_BOARDS.len());
            let mut already_done = 0usize;
            for (name, fqbn) in WARMUP_BOARDS {
                let warmed = !force && is_board_core_warmed(fqbn);
                if warmed {
                    already_done += 1;
                }
                boards.push(BoardWarmupItem {
                    name: (*name).to_string(),
                    fqbn: (*fqbn).to_string(),
                    status: if warmed { "done" } else { "pending" }.to_string(),
                    elapsed_secs: None,
                    error: None,
                });
            }
            let total = boards.len();
            st.state = "running".to_string();
            st.completed = already_done;
            st.failed = 0;
            st.total = total;
            st.progress = if total == 0 {
                1.0
            } else {
                already_done as f32 / total as f32
            };
            st.current_board = None;
            st.elapsed_secs = 0.0;
            st.needs_warmup = already_done < total;
            st.boards = boards;
        }

        let cli = self.arduino_cli.clone();
        let compile = self.compile.clone();
        let status_arc = self.status.clone();
        let running_arc = self.running.clone();

        tokio::spawn(async move {
            let warmup_sketch = vec![SketchFile {
                name: "sketch.ino".to_string(),
                content: DEFAULT_EDITOR_SKETCH.to_string(),
            }];

            info!(
                "Starting board core precompilation warmup ({} boards, force={})",
                WARMUP_BOARDS.len(),
                force
            );

            let mut was_cancelled = false;

            for (idx, (name, fqbn)) in WARMUP_BOARDS.iter().enumerate() {
                if *cancel_rx.borrow() {
                    was_cancelled = true;
                    break;
                }

                if !force
                    && is_board_core_warmed(fqbn)
                    && compile.is_request_cached(&warmup_sketch, fqbn).await
                {
                    let mut st = status_arc.write().await;
                    if let Some(item) = st.boards.get_mut(idx) {
                        item.status = "done".to_string();
                    }
                    recompute_counts(&mut st);
                    st.elapsed_secs = overall_start.elapsed().as_secs_f32();
                    continue;
                }

                // Yield CPU/disk immediately if the user started an interactive compilation
                Self::wait_until_user_idle().await;
                if *cancel_rx.borrow() {
                    was_cancelled = true;
                    break;
                }

                {
                    let mut st = status_arc.write().await;
                    if let Some(item) = st.boards.get_mut(idx) {
                        item.status = "running".to_string();
                        item.error = None;
                    }
                    st.current_board = Some((*name).to_string());
                    st.elapsed_secs = overall_start.elapsed().as_secs_f32();
                }

                if force {
                    purge_board_build_cache(fqbn);
                }

                info!("Warming up core & starter cache for {} ({})...", name, fqbn);
                let board_start = std::time::Instant::now();
                let req = CompileRequest {
                    files: Some(warmup_sketch.clone()),
                    board: Some((*fqbn).to_string()),
                    initiated_by: Some("warmup".to_string()),
                    // Bypass prebuilt SHA-256 artifact JSON whenever core.a is missing or forced,
                    // so arduino-cli actually runs and compiles core.a + build.options.json on disk.
                    skip_cache: force || !is_board_core_warmed(fqbn),
                    ..Default::default()
                };

                let compile_outcome = tokio::select! {
                    res = compile.execute_compile(req.clone()) => Some(Ok::<_, String>(res)),
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            was_cancelled = true;
                            None
                        } else {
                            Some(Ok(compile.execute_compile(req).await))
                        }
                    }
                };

                if was_cancelled {
                    let mut st = status_arc.write().await;
                    if let Some(item) = st.boards.get_mut(idx) {
                        if item.status == "running" {
                            item.status = "skipped".to_string();
                        }
                    }
                    break;
                }

                let board_secs = board_start.elapsed().as_secs_f32();
                let mut st = status_arc.write().await;
                match compile_outcome {
                    Some(Ok(res)) if res.success && is_board_core_warmed(fqbn) => {
                        info!("Warmup OK for {} in {:.1}s", name, board_secs);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "done".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = None;
                        }
                    }
                    Some(Ok(res)) if res.success => {
                        let msg =
                            "La compilación terminó sin generar core.a en la caché local".to_string();
                        warn!("Warmup incomplete for {}: {}", name, msg);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "error".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = Some(msg);
                        }
                    }
                    Some(Ok(res)) => {
                        let msg = res
                            .error
                            .unwrap_or_else(|| "Error de compilación".to_string());
                        warn!("Warmup failed for {}: {}", name, msg);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "error".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = Some(msg);
                        }
                    }
                    Some(Err(err)) => {
                        warn!("Warmup error for {}: {}", name, err);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "error".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = Some(err);
                        }
                    }
                    None => {}
                }

                recompute_counts(&mut st);
                st.elapsed_secs = overall_start.elapsed().as_secs_f32();
            }

            {
                let mut st = status_arc.write().await;
                st.current_board = None;
                st.elapsed_secs = overall_start.elapsed().as_secs_f32();
                if was_cancelled {
                    st.state = "cancelled".to_string();
                    for item in &mut st.boards {
                        if item.status == "pending" || item.status == "running" {
                            item.status = "skipped".to_string();
                        }
                    }
                } else {
                    st.state = "done".to_string();
                    st.progress = 1.0;
                    st.needs_warmup = st.failed > 0;
                }
            }

            running_arc.store(false, Ordering::SeqCst);
            info!(
                "Board warmup finished (cancelled={}, elapsed={:.1}s)",
                was_cancelled,
                overall_start.elapsed().as_secs_f32()
            );

            if !was_cancelled {
                Self::seed_default_artifacts_and_core_libs(cli, compile, running_arc).await;
            }
        });

        self.status.read().await.clone()
    }

    pub async fn cancel(&self) -> WarmupStatus {
        if let Some(ref tx) = *self.cancel_tx.read().await {
            let _ = tx.send(true);
        }
        let mut st = self.status.write().await;
        if st.state == "running" {
            st.state = "cancelled".to_string();
            st.current_board = None;
        }
        st.clone()
    }
}

pub async fn handle_warmup_status(State(service): State<Arc<WarmupService>>) -> impl IntoResponse {
    Json(service.get_status().await)
}

pub async fn handle_warmup_start(
    State(service): State<Arc<WarmupService>>,
    payload: Option<Json<WarmupStartRequest>>,
) -> impl IntoResponse {
    let force = payload.map(|p| p.force).unwrap_or(false);
    Json(service.start(force).await)
}

pub async fn handle_warmup_cancel(State(service): State<Arc<WarmupService>>) -> impl IntoResponse {
    Json(service.cancel().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_warmup_boards_cover_all_9_canonical_boards() {
        assert_eq!(WARMUP_BOARDS.len(), 9);
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "ATTinyCore:avr:attinyx5:chip=85,clock=16pll"));
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "rp2040:rp2040:rpipico"));
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "rp2040:rp2040:rpipicow"));
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "esp32:esp32:esp32"));
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "esp32:esp32:esp32s3"));
        assert!(WARMUP_BOARDS.iter().any(|(_, f)| *f == "esp32:esp32:esp32c3"));
    }

    #[test]
    fn test_recompute_counts_prevents_double_counting_and_tracks_progress() {
        let mut st = WarmupStatus {
            state: "running".to_string(),
            completed: 3,
            failed: 0,
            total: 9,
            progress: 0.0,
            current_board: None,
            elapsed_secs: 0.0,
            needs_warmup: true,
            boards: (0..9)
                .map(|i| BoardWarmupItem {
                    name: format!("Board {}", i),
                    fqbn: format!("pkg:arch:b{}", i),
                    status: if i < 4 { "done" } else if i == 4 { "error" } else { "pending" }
                        .to_string(),
                    elapsed_secs: None,
                    error: None,
                })
                .collect(),
        };

        recompute_counts(&mut st);
        assert_eq!(st.completed, 4);
        assert_eq!(st.failed, 1);
        assert!(st.needs_warmup);
        assert!((st.progress - (5.0 / 9.0)).abs() < 1e-5);

        for b in &mut st.boards {
            b.status = "done".to_string();
        }
        recompute_counts(&mut st);
        assert_eq!(st.completed, 9);
        assert_eq!(st.failed, 0);
        assert!(!st.needs_warmup);
        assert!((st.progress - 1.0).abs() < 1e-6);
    }
}
