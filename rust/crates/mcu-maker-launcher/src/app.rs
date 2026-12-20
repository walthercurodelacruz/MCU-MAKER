use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::path::PathBuf;
use eframe::egui::{self, Align, Button, Color32, Layout, Margin, RichText, Rounding, ScrollArea, Stroke};

use crate::process::ProcessManager;
use crate::theme::*;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LauncherWiFiConfig {
    pub ssid: String,
    pub password: String,
    pub universal_redirect: bool,
    pub virtual_ap_name: String,
    pub virtual_channel: u32,
}

impl Default for LauncherWiFiConfig {
    fn default() -> Self {
        Self {
            ssid: "TU_RED_WIFI".to_string(),
            password: "".to_string(),
            universal_redirect: true,
            virtual_ap_name: "Espressif".to_string(),
            virtual_channel: 5,
        }
    }
}

fn get_wifi_config_path() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let candidates = [
        cwd.join("wifi_config.json"),
        cwd.join("..").join("wifi_config.json"),
        cwd.join("..").join("..").join("wifi_config.json"),
    ];
    for c in candidates {
        if c.exists() {
            return c;
        }
    }
    cwd.join("wifi_config.json")
}

fn load_wifi_config() -> LauncherWiFiConfig {
    let p = get_wifi_config_path();
    if let Ok(bytes) = std::fs::read(&p) {
        if let Ok(cfg) = serde_json::from_slice::<LauncherWiFiConfig>(&bytes) {
            return cfg;
        }
    }
    let def = LauncherWiFiConfig::default();
    let _ = save_wifi_config(&def);
    def
}

fn save_wifi_config(cfg: &LauncherWiFiConfig) -> bool {
    let p = get_wifi_config_path();
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        if std::fs::write(&p, json).is_ok() {
            return true;
        }
    }
    false
}

fn bg_post_json<T: serde::Serialize + Send + 'static>(url: String, body: Option<T>) {
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(_) => return,
        };
        rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(3))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());
            let mut req = client.post(&url);
            if let Some(ref b) = body {
                req = req.json(b);
            }
            let _ = req.send().await;
        });
    });
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WarmupBoardItem {
    pub name: String,
    pub fqbn: String,
    pub status: String,
    pub elapsed_secs: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WarmupStatus {
    pub state: String,
    pub completed: usize,
    pub failed: usize,
    pub total: usize,
    pub progress: f32,
    pub current_board: Option<String>,
    pub elapsed_secs: f32,
    pub needs_warmup: bool,
    pub boards: Vec<WarmupBoardItem>,
}

fn spawn_warmup_poller(
    weak_mgr: std::sync::Weak<ProcessManager>,
    warmup_status: Arc<Mutex<Option<WarmupStatus>>>,
    warmup_screen_open: Arc<AtomicBool>,
    warmup_auto_checked: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(_) => return,
        };
        rt.block_on(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new());

            loop {
                let Some(process_mgr) = weak_mgr.upgrade() else {
                    break;
                };
                let port = *process_mgr
                    .server_port
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let status_url = format!("http://127.0.0.1:{}/api/warmup/status", port);

                let mut sleep_ms = 600u64;
                if let Ok(resp) = client.get(&status_url).send().await {
                    if let Ok(mut st) = resp.json::<WarmupStatus>().await {
                        // On first contact after launch (retrying until resolved if POST fails),
                        // automatically start warmup when boards aren't precompiled yet.
                        if !warmup_auto_checked.load(Ordering::SeqCst) {
                            if st.needs_warmup && st.state == "idle" {
                                warmup_screen_open.store(true, Ordering::SeqCst);
                                let start_url = format!("http://127.0.0.1:{}/api/warmup/start", port);
                                match client
                                    .post(&start_url)
                                    .json(&serde_json::json!({ "force": false }))
                                    .send()
                                    .await
                                {
                                    Ok(sr) if sr.status().is_success() => {
                                        if let Ok(started_st) = sr.json::<WarmupStatus>().await {
                                            if started_st.state != "idle" || !started_st.needs_warmup {
                                                warmup_auto_checked.store(true, Ordering::SeqCst);
                                                process_mgr.add_log(
                                                    "INFO",
                                                    "Primer arranque detectado: iniciando precompilación de las 9 tarjetas para aceleración de compilaciones...",
                                                );
                                            }
                                            st = started_st;
                                        }
                                    }
                                    Ok(sr) => {
                                        process_mgr.add_log(
                                            "WARN",
                                            &format!(
                                                "Respuesta inesperada al iniciar precompilación automática (HTTP {}). Reintentando...",
                                                sr.status()
                                            ),
                                        );
                                    }
                                    Err(err) => {
                                        process_mgr.add_log(
                                            "WARN",
                                            &format!(
                                                "No se pudo iniciar precompilación automática ({}). Reintentando...",
                                                err
                                            ),
                                        );
                                    }
                                }
                            } else {
                                if st.state == "running" {
                                    warmup_screen_open.store(true, Ordering::SeqCst);
                                    process_mgr.add_log(
                                        "INFO",
                                        "Precompilación automática de tarjetas en curso...",
                                    );
                                }
                                warmup_auto_checked.store(true, Ordering::SeqCst);
                            }
                        }

                        sleep_ms = if st.state == "running" || warmup_screen_open.load(Ordering::SeqCst) {
                            450
                        } else {
                            3000
                        };
                        *warmup_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
                    }
                }

                tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
            }
        });
    });
}

pub struct LauncherApp {
    pub process_mgr: Arc<ProcessManager>,
    pub local_ip: String,
    pub server_port: u16,
    pub auto_scroll: bool,
    pub selected_tab: Tab,
    pub wifi_ssid: String,
    pub wifi_password: String,
    pub wifi_universal: bool,
    pub wifi_status_msg: Option<String>,
    pub warmup_status: Arc<Mutex<Option<WarmupStatus>>>,
    pub warmup_screen_open: Arc<AtomicBool>,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Tab {
    Suite,
    Logs,
    Settings,
}

impl LauncherApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Register Google Roboto and Font Awesome Free fonts for crisp vector rendering
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "roboto-regular".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/Roboto-Regular.ttf")),
        );
        fonts.font_data.insert(
            "roboto-medium".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/Roboto-Medium.ttf")),
        );
        fonts.font_data.insert(
            "roboto-bold".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/Roboto-Bold.ttf")),
        );
        fonts.font_data.insert(
            "fa-solid".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/fa-solid-900.ttf")),
        );
        fonts.font_data.insert(
            "fa-brands".to_owned(),
            egui::FontData::from_static(include_bytes!("../assets/fonts/fa-brands-400.ttf")),
        );

        // Put roboto-regular & roboto-medium as primary, then fa-solid & fa-brands for fallback icons:
        let prop = fonts.families.entry(egui::FontFamily::Proportional).or_default();
        prop.insert(0, "roboto-regular".to_owned());
        prop.insert(1, "roboto-medium".to_owned());
        prop.push("fa-solid".to_owned());
        prop.push("fa-brands".to_owned());

        let mono = fonts.families.entry(egui::FontFamily::Monospace).or_default();
        mono.push("fa-solid".to_owned());
        mono.push("fa-brands".to_owned());

        // Dedicated icons font family
        fonts.families.insert(
            egui::FontFamily::Name("icons".into()),
            vec!["fa-solid".to_owned(), "fa-brands".to_owned()],
        );

        cc.egui_ctx.set_fonts(fonts);

        let port = 8001;
        let mgr = Arc::new(ProcessManager::new(port));
        
        let local_ip = local_ip_address::local_ip()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|_| "127.0.0.1".to_string());

        let wifi_cfg = load_wifi_config();

        mgr.add_log("INFO", "MCU Maker Launcher inicializado con tipografía Roboto.");
        mgr.add_log("INFO", &format!("IP Local detectada: {}", local_ip));
        mgr.add_log("INFO", &format!("Configuración Wi-Fi activa: SSID='{}', Universal={}", wifi_cfg.ssid, wifi_cfg.universal_redirect));

        // Auto start server
        mgr.start_server();

        let warmup_status: Arc<Mutex<Option<WarmupStatus>>> = Arc::new(Mutex::new(None));
        let warmup_screen_open = Arc::new(AtomicBool::new(false));
        let warmup_auto_checked = Arc::new(AtomicBool::new(false));
        spawn_warmup_poller(
            Arc::downgrade(&mgr),
            warmup_status.clone(),
            warmup_screen_open.clone(),
            warmup_auto_checked,
        );

        Self {
            process_mgr: mgr,
            local_ip,
            server_port: port,
            auto_scroll: true,
            selected_tab: Tab::Suite,
            wifi_ssid: wifi_cfg.ssid,
            wifi_password: wifi_cfg.password,
            wifi_universal: wifi_cfg.universal_redirect,
            wifi_status_msg: None,
            warmup_status,
            warmup_screen_open,
        }
    }

    pub fn trigger_warmup(&self, force: bool) {
        self.warmup_screen_open.store(true, Ordering::SeqCst);
        {
            let mut guard = self.warmup_status.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut st) = *guard {
                st.state = "running".to_string();
                st.failed = 0;
                st.elapsed_secs = 0.0;
                st.needs_warmup = true;
                if force {
                    st.completed = 0;
                    st.progress = 0.0;
                    st.current_board = None;
                    for b in &mut st.boards {
                        b.status = "pending".to_string();
                        b.elapsed_secs = None;
                        b.error = None;
                    }
                }
            }
        }
        let port = self.server_port;
        let warmup_status = self.warmup_status.clone();
        let process_mgr = self.process_mgr.clone();
        let url = format!("http://127.0.0.1:{}/api/warmup/start", port);
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(_) => return,
            };
            rt.block_on(async move {
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new());
                match client
                    .post(&url)
                    .json(&serde_json::json!({ "force": force }))
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(started_st) = resp.json::<WarmupStatus>().await {
                            *warmup_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(started_st);
                        }
                    }
                    Ok(resp) => {
                        process_mgr.add_log(
                            "WARN",
                            &format!("No se pudo iniciar optimización de tarjetas (HTTP {}).", resp.status()),
                        );
                    }
                    Err(err) => {
                        process_mgr.add_log(
                            "WARN",
                            &format!("Error conectando con el servidor para optimizar tarjetas: {}", err),
                        );
                    }
                }
            });
        });
        let msg = if force {
            "Forzando precompilación completa de las 9 tarjetas..."
        } else {
            "Iniciando precompilación de las 9 tarjetas..."
        };
        self.process_mgr.add_log("INFO", msg);
    }

    pub fn cancel_warmup(&self) {
        self.warmup_screen_open.store(false, Ordering::SeqCst);
        let port = self.server_port;
        bg_post_json::<()>(format!("http://127.0.0.1:{}/api/warmup/cancel", port), None);
        self.process_mgr.add_log("WARN", "Precompilación inicial omitida por el usuario.");
    }

    pub fn save_wifi_settings(&mut self) {
        let cfg = LauncherWiFiConfig {
            ssid: self.wifi_ssid.trim().to_string(),
            password: self.wifi_password.clone(),
            universal_redirect: self.wifi_universal,
            virtual_ap_name: "Espressif".to_string(),
            virtual_channel: 5,
        };
        save_wifi_config(&cfg);

        // Post to running server asynchronously without blocking GUI
        let port = self.server_port;
        let cfg_clone = cfg.clone();
        bg_post_json(format!("http://localhost:{}/api/config/wifi", port), Some(cfg_clone));
        bg_post_json::<()>(format!("http://localhost:{}/api/cache/clear", port), None);

        self.clear_artifacts_cache();

        self.wifi_status_msg = Some(format!("{}  Wi-Fi '{}' guardada y aplicada", ICON_CHECK, self.wifi_ssid));
        self.process_mgr.add_log("SUCCESS", &format!("Configuración Wi-Fi guardada: SSID='{}', Universal={}", self.wifi_ssid, self.wifi_universal));
        self.process_mgr.add_log("INFO", "Caché de compilación purgada para aplicar la nueva configuración Wi-Fi.");
    }

    pub fn clear_artifacts_cache(&self) {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let dirs = [
            cwd.join("artifacts"),
            cwd.join("..").join("artifacts"),
            cwd.join("..").join("..").join("artifacts"),
            cwd.join("backend").join("artifacts"),
            cwd.join("..").join("backend").join("artifacts"),
            cwd.join("..").join("..").join("backend").join("artifacts"),
        ];
        for d in dirs {
            if d.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&d) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.extension().and_then(|s| s.to_str()) == Some("json") {
                            let _ = std::fs::remove_file(p);
                        }
                    }
                }
            }
        }
    }
}

fn render_tab_button(ui: &mut egui::Ui, is_selected: bool, icon: &str, label: &str) -> bool {
    let padding = egui::vec2(16.0, 7.5);
    let (icon_color, label_color) = if is_selected {
        (COLOR_CYAN_LIGHT, COLOR_TEXT_PRIMARY)
    } else {
        (COLOR_TEXT_MUTED, COLOR_TEXT_MUTED)
    };

    let icon_font = egui::FontId::new(13.5, egui::FontFamily::Name("icons".into()));
    let label_font = egui::FontId::proportional(12.5);

    let icon_galley = ui.painter().layout_no_wrap(icon.to_string(), icon_font, icon_color);
    let label_galley = ui.painter().layout_no_wrap(label.to_string(), label_font, label_color);

    let gap = 8.0;
    let content_size = egui::vec2(
        icon_galley.size().x + gap + label_galley.size().x,
        icon_galley.size().y.max(label_galley.size().y),
    );
    let total_size = content_size + padding * 2.0;

    let (raw_rect, response) = ui.allocate_exact_size(total_size, egui::Sense::click());
    let rect = egui::Rect::from_min_size(
        egui::pos2(raw_rect.min.x.round(), raw_rect.min.y.round()),
        egui::vec2(total_size.x.round(), total_size.y.round()),
    );

    let (bg, stroke) = if is_selected {
        (
            Color32::from_rgb(28, 38, 60),
            Stroke::new(1.0_f32, Color32::from_rgb(45, 62, 92)),
        )
    } else if response.hovered() {
        (
            Color32::from_rgb(20, 28, 44),
            Stroke::new(1.0_f32, Color32::from_rgb(34, 46, 70)),
        )
    } else {
        (Color32::TRANSPARENT, Stroke::NONE)
    };

    if bg != Color32::TRANSPARENT || stroke != Stroke::NONE {
        ui.painter().rect(rect, Rounding::same(7.0), bg, stroke);
    }

    let icon_size = icon_galley.size();
    let label_size = label_galley.size();

    let icon_pos = egui::pos2(
        rect.min.x + padding.x,
        (rect.center().y - icon_size.y / 2.0).round(),
    );
    ui.painter().galley(icon_pos, icon_galley, icon_color);

    let label_pos = egui::pos2(
        (rect.min.x + padding.x + icon_size.x + gap).round(),
        (rect.center().y - label_size.y / 2.0).round(),
    );
    ui.painter().galley(label_pos, label_galley, label_color);

    response.clicked()
}

impl Drop for LauncherApp {
    fn drop(&mut self) {
        self.process_mgr.stop_server();
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        apply_theme(ctx);

        // ── Top Navigation Bar ───────────────────────────────────────────────
        egui::TopBottomPanel::top("top_header")
            .frame(egui::Frame {
                inner_margin: egui::Margin::symmetric(24.0_f32, 14.0_f32),
                fill: COLOR_BG,
                stroke: Stroke::new(1.0_f32, COLOR_CARD_BORDER),
                ..Default::default()
            })
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Logo Icon (frameless vector glyph)
                    render_icon_badge(ui, ICON_BOLT, COLOR_CYAN_LIGHT);

                    ui.add_space(10.0);

                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("MCU MAKER")
                                .color(COLOR_TEXT_PRIMARY)
                                .size(17.5)
                                .strong(),
                        );
                        ui.label(
                            RichText::new("Suite de Simulación Electrónica & Launcher Nativo")
                                .color(COLOR_TEXT_MUTED)
                                .size(11.5),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let is_running = self.process_mgr.is_server_running();
                        if is_running {
                            render_pill(
                                ui,
                                "● ONLINE",
                                COLOR_GREEN,
                                Color32::from_rgba_unmultiplied(16, 185, 129, 32),
                                Some(Color32::from_rgba_unmultiplied(16, 185, 129, 100)),
                            );
                        } else {
                            render_pill(
                                ui,
                                "● DETENIDO",
                                COLOR_RED,
                                Color32::from_rgba_unmultiplied(239, 68, 68, 32),
                                Some(Color32::from_rgba_unmultiplied(239, 68, 68, 100)),
                            );
                        }

                        render_chip(ui, &format!("Puerto: {}", self.server_port), COLOR_CYAN);
                        render_chip(ui, &format!("LAN: {}", self.local_ip), COLOR_TEXT_MUTED);
                    });
                });
            });

        // ── Bottom status & quick log toggler ────────────────────────────────
        egui::TopBottomPanel::bottom("bottom_bar")
            .frame(egui::Frame {
                inner_margin: egui::Margin::symmetric(24.0_f32, 10.0_f32),
                fill: COLOR_BG,
                stroke: Stroke::new(1.0_f32, COLOR_CARD_BORDER),
                ..Default::default()
            })
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(concat!("MCU Maker v", env!("CARGO_PKG_VERSION"), "  |  Desarrollado por Walther Curo De La Cruz"))
                            .color(COLOR_TEXT_DIM)
                            .size(11.5),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(Button::new(RichText::new(format!("{}  Consola de Eventos", ICON_TERMINAL)).size(11.5))).clicked() {
                            self.selected_tab = Tab::Logs;
                        }

                        if ui.add(Button::new(RichText::new(format!("{}  Documentación", ICON_BOOK)).size(11.5))).clicked() {
                            let cwd = std::env::current_dir().unwrap_or_default();
                            let exe_dir = std::env::current_exe()
                                .ok()
                                .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                                .unwrap_or_default();
                            let search_roots = [
                                cwd,
                                exe_dir,
                                PathBuf::from("/opt/mcu-maker"),
                                PathBuf::from("/usr/share/doc/mcu-maker"),
                            ];
                            let doc = search_roots
                                .iter()
                                .flat_map(|root| {
                                    ["MANUAL_PROYECTO_V1.md", "README.md"]
                                        .into_iter()
                                        .map(move |name| root.join(name))
                                })
                                .find(|p| p.is_file());
                            if let Some(doc_path) = doc {
                                let _ = open::that(doc_path);
                            } else {
                                let _ = open::that(format!("http://localhost:{}/", self.server_port));
                            }
                        }
                    });
                });
            });

        // ── Central Panel ────────────────────────────────────────────────────
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.warmup_screen_open.load(Ordering::SeqCst) {
                self.render_warmup_screen(ui);
                return;
            }

            ui.add_space(8.0);

            // Modern Segmented Tabs Bar
            egui::Frame {
                inner_margin: Margin::symmetric(4.0, 4.0),
                rounding: Rounding::same(9.0),
                fill: Color32::from_rgb(12, 17, 28),
                stroke: Stroke::new(1.0_f32, Color32::from_rgb(26, 36, 54)),
                ..Default::default()
            }
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if render_tab_button(ui, self.selected_tab == Tab::Suite, ICON_BOXES, "Aplicaciones y Módulos") {
                        self.selected_tab = Tab::Suite;
                    }
                    if render_tab_button(ui, self.selected_tab == Tab::Logs, ICON_TERMINAL, "Consola de Eventos") {
                        self.selected_tab = Tab::Logs;
                    }
                    if render_tab_button(ui, self.selected_tab == Tab::Settings, ICON_GEAR, "Configuración") {
                        self.selected_tab = Tab::Settings;
                    }
                });
            });

            ui.add_space(10.0);

            match self.selected_tab {
                Tab::Suite => {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.render_cards(ui);
                        });
                }
                Tab::Logs => {
                    self.render_logs_view(ui);
                }
                Tab::Settings => {
                    self.render_settings(ui);
                }
            }
        });

        // Request repaint for smooth state updates
        let repaint_ms = if self.warmup_screen_open.load(Ordering::SeqCst) {
            250
        } else {
            500
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(repaint_ms));
    }
}

impl LauncherApp {
    fn render_warmup_screen(&mut self, ui: &mut egui::Ui) {
        let snapshot = self
            .warmup_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(8.0);
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());

                    let (state, completed, failed, total, progress, current_board, elapsed_secs, boards) =
                        match snapshot {
                            Some(ref s) => (
                                s.state.as_str(),
                                s.completed,
                                s.failed,
                                s.total,
                                s.progress,
                                s.current_board.as_deref(),
                                s.elapsed_secs,
                                s.boards.as_slice(),
                            ),
                            None => ("running", 0, 0, 9, 0.0, Some("Inicializando motor..."), 0.0, &[][..]),
                        };

                    let is_running = state == "running";
                    let is_done = state == "done";

                    ui.horizontal(|ui| {
                        render_icon_badge(
                            ui,
                            if is_done { ICON_CHECK } else { ICON_CHIP },
                            if is_done { COLOR_GREEN } else { COLOR_CYAN_LIGHT },
                        );
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let title = if is_done {
                                    "¡Todas las tarjetas están precompiladas y listas!"
                                } else {
                                    "Preparando MCU Maker por primera vez..."
                                };
                                ui.label(
                                    RichText::new(title)
                                        .size(17.0)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                if is_running {
                                    render_pill(
                                        ui,
                                        "OPTIMIZANDO",
                                        COLOR_CYAN_LIGHT,
                                        Color32::from_rgba_unmultiplied(34, 211, 238, 28),
                                        Some(Color32::from_rgba_unmultiplied(34, 211, 238, 90)),
                                    );
                                } else if is_done && failed == 0 {
                                    render_pill(
                                        ui,
                                        "LISTO",
                                        COLOR_GREEN,
                                        Color32::from_rgba_unmultiplied(16, 185, 129, 32),
                                        Some(Color32::from_rgba_unmultiplied(16, 185, 129, 100)),
                                    );
                                } else {
                                    let (pill_label, pill_color) = if state == "cancelled" {
                                        ("OMITIDA", COLOR_AMBER)
                                    } else {
                                        ("EN ESPERA", COLOR_TEXT_MUTED)
                                    };
                                    render_pill(
                                        ui,
                                        pill_label,
                                        pill_color,
                                        Color32::from_rgba_unmultiplied(148, 163, 184, 24),
                                        Some(Color32::from_rgba_unmultiplied(148, 163, 184, 80)),
                                    );
                                }
                            });
                            ui.add_space(3.0);
                            let subtitle = if is_done {
                                "Los núcleos de compilación quedaron en caché local. Desde ahora tus simulaciones compilarán en pocos segundos."
                            } else {
                                "Precompilando los núcleos de las 9 tarjetas para que cada simulación arranque rápido. Esto solo se ejecuta una vez."
                            };
                            ui.label(RichText::new(subtitle).size(12.2).color(COLOR_TEXT_MUTED));
                        });
                    });

                    ui.add_space(14.0);

                    // Overall progress bar
                    let bar_color = if is_done && failed == 0 {
                        COLOR_GREEN
                    } else {
                        COLOR_CYAN
                    };
                    ui.add(
                        egui::ProgressBar::new(progress.clamp(0.0, 1.0))
                            .desired_height(18.0)
                            .fill(bar_color)
                            .show_percentage()
                            .animate(is_running),
                    );

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let status_line = if let Some(b) = current_board {
                            format!("Compilando núcleo de: {}  ({}/{} completadas)", b, completed, total)
                        } else if is_done {
                            if failed == 0 {
                                format!("{}/{} tarjetas optimizadas correctamente", completed, total)
                            } else {
                                format!("{}/{} tarjetas listas ({} con aviso)", completed, total, failed)
                            }
                        } else {
                            format!("{}/{} tarjetas listas", completed, total)
                        };
                        ui.label(RichText::new(status_line).size(12.0).color(COLOR_TEXT_PRIMARY));

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let secs = elapsed_secs as u64;
                            render_chip(
                                ui,
                                &format!("Tiempo: {:02}:{:02}", secs / 60, secs % 60),
                                COLOR_TEXT_MUTED,
                            );
                        });
                    });

                    ui.add_space(12.0);

                    // Per-board checklist
                    egui::Frame {
                        inner_margin: Margin::symmetric(12.0, 10.0),
                        rounding: Rounding::same(8.0),
                        fill: Color32::from_rgb(10, 15, 26),
                        stroke: Stroke::new(1.0_f32, Color32::from_rgb(26, 36, 54)),
                        ..Default::default()
                    }
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for item in boards {
                            ui.horizontal(|ui| {
                                let (icon, color, badge_text) = match item.status.as_str() {
                                    "done" => (ICON_CHECK, COLOR_GREEN, "Lista"),
                                    "running" => (ICON_RESTART, COLOR_CYAN_LIGHT, "Compilando..."),
                                    "error" => ("\u{f00d}", COLOR_RED, "Error"),
                                    "skipped" => ("\u{f051}", COLOR_AMBER, "Omitida"),
                                    _ => ("\u{f017}", COLOR_TEXT_DIM, "En espera"),
                                };
                                ui.label(
                                    RichText::new(icon)
                                        .font(egui::FontId::new(12.0, egui::FontFamily::Name("icons".into())))
                                        .color(color),
                                );
                                ui.add_space(4.0);
                                let name_rich = if item.status == "running" {
                                    RichText::new(&item.name).size(12.5).strong().color(COLOR_CYAN_LIGHT)
                                } else if item.status == "done" {
                                    RichText::new(&item.name).size(12.5).color(COLOR_TEXT_PRIMARY)
                                } else {
                                    RichText::new(&item.name).size(12.5).color(COLOR_TEXT_MUTED)
                                };
                                ui.label(name_rich);

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let right_text = if let Some(t) = item.elapsed_secs {
                                        format!("{} ({:.1}s)", badge_text, t)
                                    } else if let Some(ref err) = item.error {
                                        let short: String = err.chars().take(48).collect();
                                        format!("Error: {}", short)
                                    } else {
                                        badge_text.to_string()
                                    };
                                    ui.label(RichText::new(right_text).size(11.5).color(color));
                                });
                            });
                            ui.add_space(2.0);
                        }
                    });

                    ui.add_space(14.0);

                    // Action buttons
                    ui.horizontal(|ui| {
                        if is_done {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(format!("{}  Abrir Simulador Ahora", ICON_PLAY))
                                            .color(Color32::from_rgb(11, 15, 25))
                                            .size(12.5)
                                            .strong(),
                                    )
                                    .fill(COLOR_CYAN),
                                )
                                .clicked()
                            {
                                self.warmup_screen_open.store(false, Ordering::SeqCst);
                                let _ = open::that(format!("http://localhost:{}", self.server_port));
                            }
                            if ui
                                .add(Button::new(RichText::new("Ir al Panel Principal").size(12.0)))
                                .clicked()
                            {
                                self.warmup_screen_open.store(false, Ordering::SeqCst);
                            }
                            if ui
                                .add(Button::new(RichText::new(format!("{}  Forzar Optimización", ICON_RESTART)).size(12.0)))
                                .clicked()
                            {
                                self.trigger_warmup(true);
                            }
                        } else if is_running {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(format!("{}  Continuar en 2º Plano", ICON_ROCKET))
                                            .color(Color32::from_rgb(11, 15, 25))
                                            .size(12.0)
                                            .strong(),
                                    )
                                    .fill(COLOR_CYAN),
                                )
                                .clicked()
                            {
                                self.warmup_screen_open.store(false, Ordering::SeqCst);
                            }
                            if ui
                                .add(Button::new(RichText::new("Omitir por ahora").size(12.0)))
                                .clicked()
                            {
                                self.cancel_warmup();
                            }
                        } else {
                            if ui
                                .add(
                                    Button::new(
                                        RichText::new(format!("{}  Iniciar Optimización", ICON_BOLT))
                                            .color(Color32::from_rgb(11, 15, 25))
                                            .size(12.0)
                                            .strong(),
                                    )
                                    .fill(COLOR_CYAN),
                                )
                                .clicked()
                            {
                                self.trigger_warmup(false);
                            }
                            if ui
                                .add(Button::new(RichText::new(format!("{}  Forzar Todas (9/9)", ICON_RESTART)).size(12.0)))
                                .clicked()
                            {
                                self.trigger_warmup(true);
                            }
                            if ui
                                .add(Button::new(RichText::new("Cerrar").size(12.0)))
                                .clicked()
                            {
                                self.warmup_screen_open.store(false, Ordering::SeqCst);
                            }
                        }
                    });
                });
            });
    }

    fn render_cards(&mut self, ui: &mut egui::Ui) {
        let is_running = self.process_mgr.is_server_running();
        let warmup_snap = self
            .warmup_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Compact background warmup banner if user chose to continue in background
        if let Some(ref ws) = warmup_snap {
            if ws.state == "running" {
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let board_lbl = ws
                            .current_board
                            .as_deref()
                            .unwrap_or("tarjetas");
                        ui.label(
                            RichText::new(format!(
                                "{}  Precompilando en 2º plano: {} ({}/{})",
                                ICON_CHIP, board_lbl, ws.completed, ws.total
                            ))
                            .size(12.2)
                            .strong()
                            .color(COLOR_CYAN_LIGHT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(Button::new(RichText::new("Ver Progreso").size(11.5))).clicked() {
                                self.warmup_screen_open.store(true, Ordering::SeqCst);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::ProgressBar::new(ws.progress.clamp(0.0, 1.0))
                            .desired_height(10.0)
                            .fill(COLOR_CYAN)
                            .animate(true),
                    );
                });
                ui.add_space(10.0);
            }
        }

        // ── Card 1: MCU Maker Studio ─────────────────────────────────────────
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                render_icon_badge(ui, ICON_ROCKET, COLOR_CYAN);
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("MCU Maker Studio").size(16.0).strong().color(COLOR_TEXT_PRIMARY));
                        render_pill(
                            ui,
                            "LISTO",
                            COLOR_CYAN,
                            Color32::from_rgba_unmultiplied(6, 182, 212, 32),
                            Some(Color32::from_rgba_unmultiplied(6, 182, 212, 100)),
                        );
                    });
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new("Simulador interactivo en tiempo real con soporte AVR8 (Arduino), ESP32, RP2040 y motor analógico SPICE (ngspice-WASM).")
                            .size(12.5)
                            .color(COLOR_TEXT_MUTED),
                    );
                });
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add(Button::new(RichText::new(format!("{}  Abrir Simulador en Navegador", ICON_PLAY)).color(Color32::from_rgb(11, 15, 25)).size(12.0).strong()).fill(COLOR_CYAN)).clicked() {
                    let _ = open::that(format!("http://localhost:{}", self.server_port));
                }

                if let Some(ref ws) = warmup_snap {
                    if ws.state == "running" {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(Button::new(
                                    RichText::new(format!(
                                        "{}  Optimizando ({}/{})",
                                        ICON_BOLT, ws.completed, ws.total
                                    ))
                                    .size(12.0)
                                    .color(COLOR_CYAN_LIGHT),
                                ))
                                .clicked()
                            {
                                self.warmup_screen_open.store(true, Ordering::SeqCst);
                            }
                        });
                    } else if ws.state == "done" && ws.failed == 0 && !ws.needs_warmup {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(Button::new(
                                    RichText::new(format!("{}  Forzar Optimización", ICON_RESTART))
                                        .size(12.0),
                                ))
                                .clicked()
                            {
                                self.trigger_warmup(true);
                            }
                            render_pill(
                                ui,
                                &format!("{}  {}/{} TARJETAS OPTIMIZADAS", ICON_CHECK, ws.completed, ws.total),
                                COLOR_GREEN,
                                Color32::from_rgba_unmultiplied(16, 185, 129, 28),
                                Some(Color32::from_rgba_unmultiplied(16, 185, 129, 95)),
                            );
                        });
                    } else {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(Button::new(
                                    RichText::new(format!("{}  Forzar Optimización", ICON_RESTART))
                                        .size(12.0),
                                ))
                                .clicked()
                            {
                                self.trigger_warmup(true);
                            }
                            if ws.needs_warmup
                                && ui
                                    .add(Button::new(
                                        RichText::new(format!(
                                            "{}  Optimizar Tarjetas ({}/{})",
                                            ICON_BOLT, ws.completed, ws.total
                                        ))
                                        .size(12.0),
                                    ))
                                    .clicked()
                            {
                                self.trigger_warmup(false);
                            }
                        });
                    }
                }
            });
        });

        ui.add_space(10.0);

        // ── Card 2: MCU Maker Rust Core Engine ────────────────────────────────
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                render_icon_badge(ui, ICON_RUST, COLOR_GREEN);
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Motor de Backend (Rust Core)").size(16.0).strong().color(COLOR_TEXT_PRIMARY));
                        if is_running {
                            render_pill(
                                ui,
                                "ACTIVO",
                                COLOR_GREEN,
                                Color32::from_rgba_unmultiplied(16, 185, 129, 32),
                                Some(Color32::from_rgba_unmultiplied(16, 185, 129, 100)),
                            );
                        } else {
                            render_pill(
                                ui,
                                "INACTIVO",
                                COLOR_RED,
                                Color32::from_rgba_unmultiplied(239, 68, 68, 32),
                                Some(Color32::from_rgba_unmultiplied(239, 68, 68, 100)),
                            );
                        }
                    });
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new("Servidor asíncrono nativo en Rust con Axum y Tokio. Compila sketches multi-archivo, gestiona la caché SHA-256 y provee WebSockets de telemetría.")
                            .size(12.5)
                            .color(COLOR_TEXT_MUTED),
                    );
                });
            });

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if is_running {
                    if ui.add(Button::new(RichText::new(format!("{}  Detener Servidor", ICON_POWER)).size(12.0))).clicked() {
                        self.process_mgr.stop_server();
                    }
                    if ui.add(Button::new(RichText::new(format!("{}  Reiniciar", ICON_RESTART)).size(12.0))).clicked() {
                        self.process_mgr.restart_server();
                    }
                } else {
                    if ui.add(Button::new(RichText::new(format!("{}  Iniciar Servidor", ICON_PLAY)).color(Color32::from_rgb(11, 15, 25)).size(12.0).strong()).fill(COLOR_GREEN)).clicked() {
                        self.process_mgr.start_server();
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_chip(ui, &format!("Endpoint: http://localhost:{}/health", self.server_port), COLOR_TEXT_MUTED);
                });
            });
        });

        ui.add_space(10.0);

        // ── Card 3: LAN IoT Gateway ──────────────────────────────────────────
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                render_icon_badge(ui, ICON_GLOBE, COLOR_BLUE);
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Pasarela IoT en Red Local (LAN Gateway)").size(16.0).strong().color(COLOR_TEXT_PRIMARY));
                        render_pill(
                            ui,
                            "ZERO-CONFIG",
                            COLOR_CYAN_LIGHT,
                            Color32::from_rgba_unmultiplied(34, 211, 238, 28),
                            Some(Color32::from_rgba_unmultiplied(34, 211, 238, 90)),
                        );
                    });
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new("Mapea y expone automáticamente los servidores web (WebServer, WiFiServer) de tu ESP32 o Pico a cualquier dispositivo de tu red WiFi.")
                            .size(12.5)
                            .color(COLOR_TEXT_MUTED),
                    );
                });
            });

            ui.add_space(12.0);
            let iot_url = format!("http://{}:{}/iot/", self.local_ip, self.server_port);
            ui.horizontal(|ui| {
                if ui.add(Button::new(RichText::new(format!("{}  Abrir Portal IoT", ICON_MOBILE)).size(12.0))).clicked() {
                    let _ = open::that(&iot_url);
                }

                if ui.add(Button::new(RichText::new(format!("{}  Copiar URL para Celular", ICON_COPY)).size(12.0))).clicked() {
                    ui.output_mut(|o| o.copied_text = iot_url.clone());
                    self.process_mgr.add_log("INFO", &format!("URL copiada al portapapeles: {}", iot_url));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_chip(ui, &iot_url, COLOR_CYAN);
                });
            });
        });

    }

    fn render_logs_view(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}  Consola de Eventos y Registros en Tiempo Real", ICON_TERMINAL)).strong().color(COLOR_TEXT_PRIMARY).size(15.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.checkbox(&mut self.auto_scroll, "Auto-scroll");
                    if ui.add(Button::new(RichText::new(format!("{}  Copiar Todo", ICON_COPY)).size(11.5))).clicked() {
                        let logs = self.process_mgr.logs.lock().unwrap_or_else(|e| e.into_inner());
                        let text = logs.iter().map(|l| format!("[{}] [{}] {}", l.timestamp, l.level, l.message)).collect::<Vec<_>>().join("\n");
                        ui.output_mut(|o| o.copied_text = text);
                    }
                    if ui.add(Button::new(RichText::new(format!("{}  Borrar Registros", ICON_TRASH)).size(11.5))).clicked() {
                        self.process_mgr.logs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                    }
                });
            });

            ui.add_space(8.0);

            ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(self.auto_scroll)
                .show(ui, |ui| {
                    let logs = self.process_mgr.logs.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    for entry in logs {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("[{}]", entry.timestamp)).color(COLOR_TEXT_MUTED).monospace().size(11.0));
                            
                            let level_color = match entry.level.as_str() {
                                "SUCCESS" => COLOR_GREEN,
                                "ERROR" | "STDERR" => COLOR_RED,
                                "WARN" => COLOR_AMBER,
                                "SERVER" => COLOR_CYAN,
                                _ => COLOR_TEXT_PRIMARY,
                            };
                            ui.label(RichText::new(format!("[{}]", entry.level)).color(level_color).monospace().size(11.0).strong());
                            ui.label(RichText::new(entry.message).color(COLOR_TEXT_PRIMARY).monospace().size(11.0));
                        });
                    }
                });
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        render_icon_badge(ui, ICON_GEAR, COLOR_CYAN);
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Configuración del Sistema y Servidor").size(16.0).strong().color(COLOR_TEXT_PRIMARY));
                            ui.label(RichText::new("Gestiona el puerto de escucha y la conectividad de la red local").size(12.5).color(COLOR_TEXT_MUTED));
                        });
                    });

                    ui.add_space(12.0);

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Puerto del Servidor:").color(COLOR_TEXT_MUTED).size(12.5));
                        ui.add(egui::DragValue::new(&mut self.server_port).range(1024..=65535));

                        ui.add_space(16.0);
                        ui.label(RichText::new("IP de Red Local:").color(COLOR_TEXT_MUTED).size(12.5));
                        render_chip(ui, &self.local_ip, COLOR_CYAN);
                    });

                    ui.add_space(12.0);
                    if ui.add(Button::new(RichText::new(format!("{}  Guardar y Reiniciar Servidor", ICON_SAVE)).color(Color32::from_rgb(11, 15, 25)).size(12.0).strong()).fill(COLOR_CYAN)).clicked() {
                        self.process_mgr.set_port(self.server_port);
                        self.process_mgr.restart_server();
                    }
                });

                ui.add_space(10.0);

                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    render_icon_badge(ui, ICON_WIFI, COLOR_GREEN);
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Configuración de Red Wi-Fi Simulada").size(16.0).strong().color(COLOR_TEXT_PRIMARY));
                            if self.wifi_universal {
                                render_pill(
                                    ui,
                                    "AUTO-CONEXIÓN UNIVERSAL",
                                    COLOR_GREEN,
                                    Color32::from_rgba_unmultiplied(16, 185, 129, 32),
                                    Some(Color32::from_rgba_unmultiplied(16, 185, 129, 100)),
                                );
                            } else {
                                render_pill(
                                    ui,
                                    "FILTRO SSID EXACTO",
                                    COLOR_CYAN_LIGHT,
                                    Color32::from_rgba_unmultiplied(34, 211, 238, 28),
                                    Some(Color32::from_rgba_unmultiplied(34, 211, 238, 90)),
                                );
                            }
                        });
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Define el SSID y contraseña con los que trabajará tu ESP32 o Pico W en el simulador.")
                                .size(12.0)
                                .color(COLOR_TEXT_MUTED),
                        );
                    });
                });

                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("SSID Wi-Fi:").color(COLOR_TEXT_MUTED).size(12.5));
                    ui.add(egui::TextEdit::singleline(&mut self.wifi_ssid).desired_width(180.0));

                    ui.add_space(12.0);
                    ui.label(RichText::new("Contraseña:").color(COLOR_TEXT_MUTED).size(12.5));
                    ui.add(egui::TextEdit::singleline(&mut self.wifi_password).password(true).desired_width(150.0));
                });

                ui.add_space(10.0);
                ui.checkbox(&mut self.wifi_universal, "Modo Universal: Conectar automáticamente cualquier SSID al AP Virtual QEMU ('Espressif')");

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add(Button::new(RichText::new(format!("{}  Guardar Configuración Wi-Fi", ICON_SAVE)).size(12.0))).clicked() {
                        self.save_wifi_settings();
                    }
                    if ui.add(Button::new(RichText::new(format!("{}  Purgar Caché de Compilación", ICON_TRASH)).size(12.0))).clicked() {
                        self.clear_artifacts_cache();
                        let port = self.server_port;
                        bg_post_json::<()>(format!("http://localhost:{}/api/cache/clear", port), None);
                        self.wifi_status_msg = Some(format!("{}  Caché purgada correctamente", ICON_CHECK));
                        self.process_mgr.add_log("INFO", "Caché de compilación purgada manualmente.");
                    }
                    if ui.add(Button::new(RichText::new(format!("{}  Forzar Optimización (9 Tarjetas)", ICON_RESTART)).size(12.0))).clicked() {
                        self.trigger_warmup(true);
                    }
                    if let Some(ref msg) = self.wifi_status_msg {
                        ui.label(RichText::new(msg).color(COLOR_GREEN).size(12.0).strong());
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(ICON_LIGHTBULB).color(COLOR_AMBER).size(12.0));
                    ui.label(
                        RichText::new("En Modo Universal puedes dejar en tu código cualquier SSID ('TU_RED_WIFI', tu red de casa, etc.) y se conectará automáticamente sin tener que cambiar el código C++.")
                            .size(11.0)
                            .color(COLOR_TEXT_DIM),
                    );
                });
            });
        });
    }
}
