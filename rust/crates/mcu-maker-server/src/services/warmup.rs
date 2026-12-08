use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use axum::{extract::State, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, RwLock};
use tracing::{info, warn};

use super::arduino_cli::{is_board_core_warmed, ArduinoCLIService, SketchFile};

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
    status: Arc<RwLock<WarmupStatus>>,
    running: Arc<AtomicBool>,
    cancel_tx: Arc<RwLock<Option<watch::Sender<bool>>>>,
}

impl WarmupService {
    pub fn new(arduino_cli: Arc<ArduinoCLIService>) -> Self {
        let initial = Self::inspect_initial_status();
        Self {
            arduino_cli,
            status: Arc::new(RwLock::new(initial)),
            running: Arc::new(AtomicBool::new(false)),
            cancel_tx: Arc::new(RwLock::new(None)),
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
        // Refresh disk state when idle so manual cache clears or normal compilations are reflected
        if st.state == "idle" || st.state == "done" {
            let fresh = Self::inspect_initial_status();
            if st.state == "idle" || fresh.completed != st.completed {
                st = fresh;
            }
        }
        st
    }

    pub async fn start(&self, force: bool) -> WarmupStatus {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return self.status.read().await.clone();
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
        let status_arc = self.status.clone();
        let running_arc = self.running.clone();

        tokio::spawn(async move {
            let overall_start = std::time::Instant::now();
            let warmup_sketch = vec![SketchFile {
                name: "sketch.ino".to_string(),
                content: "void setup() {}\nvoid loop() {}\n".to_string(),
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

                if !force && is_board_core_warmed(fqbn) {
                    let mut st = status_arc.write().await;
                    if let Some(item) = st.boards.get_mut(idx) {
                        item.status = "done".to_string();
                    }
                    st.elapsed_secs = overall_start.elapsed().as_secs_f32();
                    continue;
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

                info!("Warming up core cache for {} ({})...", name, fqbn);
                let board_start = std::time::Instant::now();

                let compile_outcome = tokio::select! {
                    res = cli.compile(&warmup_sketch, fqbn) => Some(res),
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            was_cancelled = true;
                            None
                        } else {
                            Some(cli.compile(&warmup_sketch, fqbn).await)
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
                    Some(Ok(res)) if res.success => {
                        info!("Warmup OK for {} in {:.1}s", name, board_secs);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "done".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = None;
                        }
                        st.completed += 1;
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
                        st.failed += 1;
                    }
                    Some(Err(err)) => {
                        warn!("Warmup error for {}: {}", name, err);
                        if let Some(item) = st.boards.get_mut(idx) {
                            item.status = "error".to_string();
                            item.elapsed_secs = Some(board_secs);
                            item.error = Some(err);
                        }
                        st.failed += 1;
                    }
                    None => {}
                }

                let processed = st.completed + st.failed;
                st.progress = if st.total == 0 {
                    1.0
                } else {
                    (processed as f32 / st.total as f32).clamp(0.0, 1.0)
                };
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
}
