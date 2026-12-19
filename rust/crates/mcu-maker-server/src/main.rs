use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{any, delete, get, post},
    Router,
};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::services::ServeDir;
use tracing::{info, Level};
use tracing_subscriber::FmtSubscriber;

mod config;
mod services;

use config::ServerConfig;
use services::{
    arduino_cli::ArduinoCLIService,
    compile::{
        handle_cache_clear, handle_compile_start, handle_compile_status, handle_compile_sync,
        CompileService,
    },
    compile_chip::{handle_compile_chip, handle_compile_chip_status, ChipCompileService},
    compile_rom::handle_compile_rom,
    flash::handle_flash_upload,
    intellisense::{handle_intellisense_symbols, handle_intellisense_type},
    iot_gateway::{
        handle_gateway_proxy_path, handle_gateway_proxy_root, handle_iot_portal, IoTGatewayService,
    },
    libraries::{
        handle_library_install, handle_library_list, handle_library_search,
        handle_library_uninstall,
    },
    micropython_libs::{handle_mpy_fetch, handle_mpy_search, MicroPythonLibsService},
    news::handle_news_feed,
    serial_bridge::{
        handle_bridge_ports, handle_bridge_start, handle_bridge_status, handle_bridge_stop,
        handle_bridge_ws, handle_direct_upload, handle_ide_plugin_install, handle_ide_plugin_status,
        handle_ide_plugin_uninstall, handle_ide_ports, SerialBridgeService,
    },
    simulation_ws::{handle_simulation_ws, SimulationWsManager},
    warmup::{handle_warmup_cancel, handle_warmup_start, handle_warmup_status, WarmupService},
    wifi_config::{handle_get_wifi_config, handle_update_wifi_config, WiFiConfigService},
};

#[derive(Clone)]
pub struct AppState {
    pub config: ServerConfig,
    pub arduino_cli: Arc<ArduinoCLIService>,
    pub compile: Arc<CompileService>,
    pub compile_chip: Arc<ChipCompileService>,
    pub gateway: Arc<IoTGatewayService>,
    pub mpy_libs: Arc<MicroPythonLibsService>,
    pub simulation_ws: Arc<SimulationWsManager>,
}

struct SafeStderr;

impl std::io::Write for SafeStderr {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match std::io::stderr().write(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(buf.len()),
            Err(e) => Err(e),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match std::io::stderr().flush() {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .with_writer(|| SafeStderr)
        .finish();
    tracing::subscriber::set_global_default(subscriber).ok();

    let config = ServerConfig::from_args_and_env();
    info!("Starting MCU Maker Rust Engine v{}", env!("CARGO_PKG_VERSION"));
    info!("Frontend static path: {:?}", config.frontend_dist);
    info!("Artifact cache path: {:?}", config.artifact_cache_dir);

    let arduino_cli = Arc::new(ArduinoCLIService::new(config.arduino_cli_path.clone()));
    let compile = Arc::new(CompileService::new(
        arduino_cli.clone(),
        config.artifact_cache_dir.clone(),
    ));
    let compile_chip = Arc::new(ChipCompileService::new());
    let gateway = Arc::new(IoTGatewayService::with_port(config.port));
    let mpy_libs = Arc::new(MicroPythonLibsService::new());
    let serial_bridge = Arc::new(SerialBridgeService::new());
    let simulation_ws = Arc::new(SimulationWsManager::new(gateway.clone()));
    let warmup = Arc::new(WarmupService::new(arduino_cli.clone(), compile.clone()));
    let wifi_config = Arc::new(WiFiConfigService::new());

    let state = AppState {
        config: config.clone(),
        arduino_cli: arduino_cli.clone(),
        compile: compile.clone(),
        compile_chip: compile_chip.clone(),
        gateway: gateway.clone(),
        mpy_libs: mpy_libs.clone(),
        simulation_ws: simulation_ws.clone(),
    };

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(
            |origin: &HeaderValue, parts: &axum::http::request::Parts| {
                let path = parts.uri.path();
                if is_iot_gateway_path(path) {
                    return true;
                }
                let req_host = parts
                    .headers
                    .get(header::HOST)
                    .and_then(|h| h.to_str().ok());
                origin
                    .to_str()
                    .map(|o| is_trusted_origin(o, req_host))
                    .unwrap_or(false)
            },
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    let api_router = Router::new()
        // Health
        .route("/health", get(health_check))
        .route("/health/libcache", get(health_libcache))
        // Compile
        .route("/api/compile", post(handle_compile_sync).with_state(compile.clone()))
        .route("/compile", post(handle_compile_sync).with_state(compile.clone()))
        .route("/api/compile/start", post(handle_compile_start).with_state(compile.clone()))
        .route("/compile/start", post(handle_compile_start).with_state(compile.clone()))
        .route("/api/compile/status/:job_id", get(handle_compile_status).with_state(compile.clone()))
        .route("/compile/status/:job_id", get(handle_compile_status).with_state(compile.clone()))
        .route("/api/cache/clear", post(handle_cache_clear).with_state(compile.clone()))
        .route("/cache/clear", post(handle_cache_clear).with_state(compile.clone()))
        // First-launch board core precompilation warmup
        .route("/api/warmup/status", get(handle_warmup_status).with_state(warmup.clone()))
        .route("/api/warmup/start", post(handle_warmup_start).with_state(warmup.clone()))
        .route("/api/warmup/cancel", post(handle_warmup_cancel).with_state(warmup.clone()))
        // WiFi Configuration
        .route("/api/config/wifi", get(handle_get_wifi_config).post(handle_update_wifi_config).with_state(wifi_config.clone()))
        .route("/api/config/wifi/", get(handle_get_wifi_config).post(handle_update_wifi_config).with_state(wifi_config.clone()))
        // Custom Chips
        .route("/api/compile-chip", post(handle_compile_chip).with_state(compile_chip.clone()))
        .route("/api/compile-chip/", post(handle_compile_chip).with_state(compile_chip.clone()))
        .route("/api/compile-chip/status", get(handle_compile_chip_status).with_state(compile_chip.clone()))
        // ROM Compile
        .route("/api/compile-rom", post(handle_compile_rom))
        .route("/api/compile-rom/", post(handle_compile_rom))
        // Libraries
        .route("/api/libraries/search", get(handle_library_search).with_state(arduino_cli.clone()))
        .route("/api/libraries/install", post(handle_library_install).with_state(arduino_cli.clone()))
        .route("/api/libraries/uninstall", delete(handle_library_uninstall).with_state(arduino_cli.clone()))
        .route("/api/libraries/list", get(handle_library_list).with_state(arduino_cli.clone()))
        // MicroPython Libs
        .route("/api/micropython-libs/search", get(handle_mpy_search).with_state(mpy_libs.clone()))
        .route("/api/micropython-libs/fetch", post(handle_mpy_fetch).with_state(mpy_libs.clone()))
        // Intellisense
        .route("/api/intellisense/type/:name", get(handle_intellisense_type))
        .route("/api/intellisense/symbols/:spec", get(handle_intellisense_symbols))
        // News
        .route("/api/news/feed", get(handle_news_feed))
        // Hardware Flash
        .route("/api/flash/upload", post(handle_flash_upload).with_state(arduino_cli.clone()))
        // Virtual USB / COM Bridge Mode (Arduino IDE <-> Simulated Board)
        .route("/api/serial-bridge/ports", get(handle_bridge_ports))
        .route("/api/serial-bridge/status", get(handle_bridge_status).with_state(serial_bridge.clone()))
        .route("/api/serial-bridge/start", post(handle_bridge_start).with_state(serial_bridge.clone()))
        .route("/api/serial-bridge/stop", post(handle_bridge_stop).with_state(serial_bridge.clone()))
        .route("/api/serial-bridge/ws/:board_id", get(handle_bridge_ws).with_state(serial_bridge.clone()))
        // Native Arduino IDE 2.x integration (0 drivers): pluggable discovery / monitor / upload
        .route("/api/serial-bridge/ide-ports", get(handle_ide_ports).with_state(serial_bridge.clone()))
        .route("/api/serial-bridge/direct-upload", post(handle_direct_upload).with_state(serial_bridge.clone()).layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)))
        .route("/api/serial-bridge/ide-plugin/status", get(handle_ide_plugin_status))
        .route("/api/serial-bridge/ide-plugin/install", post(handle_ide_plugin_install))
        .route("/api/serial-bridge/ide-plugin/uninstall", post(handle_ide_plugin_uninstall))
        // Simulation WebSocket
        .route("/api/simulation/ws/:client_id", get(handle_simulation_ws).with_state(simulation_ws.clone()))
        .route("/simulation/ws/:client_id", get(handle_simulation_ws).with_state(simulation_ws.clone()))
        // IoT Gateway reverse proxy
        .route("/api/gateway/:client_id", any(handle_gateway_proxy_root).with_state(gateway.clone()))
        .route("/api/gateway/:client_id/", any(handle_gateway_proxy_root).with_state(gateway.clone()))
        .route("/api/gateway/:client_id/*path", any(handle_gateway_proxy_path).with_state(gateway.clone()))
        .route("/gateway/:client_id", any(handle_gateway_proxy_root).with_state(gateway.clone()))
        .route("/gateway/:client_id/", any(handle_gateway_proxy_root).with_state(gateway.clone()))
        .route("/gateway/:client_id/*path", any(handle_gateway_proxy_path).with_state(gateway.clone()))
        // IoT Portal
        .route("/iot", get(handle_iot_portal).with_state(gateway.clone()))
        .route("/iot/", get(handle_iot_portal).with_state(gateway.clone()))
        .route("/iot/*path", get(handle_iot_portal).with_state(gateway.clone()))
        // Unmatched /api/* endpoints must return JSON 404 instead of SPA HTML
        .route("/api/*path", any(api_not_found))
        .layer(middleware::from_fn(security_guard_middleware));

    // Static assets router
    let assets_dir = config.frontend_dist.join("assets");
    let app = if assets_dir.is_dir() {
        info!("Serving static assets from {:?}", assets_dir);
        api_router
            .nest_service("/assets", ServeDir::new(assets_dir))
            .fallback(handle_spa_fallback)
            .with_state(state)
            .layer(cors)
    } else {
        api_router
            .fallback(handle_spa_fallback)
            .with_state(state)
            .layer(cors)
    };

    let bind_addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let local_ip = local_ip_address::local_ip()
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string());

    println!("\x1b[36m=====================================================\x1b[0m");
    println!("\x1b[1;36m       MCU MAKER RUST ENGINE & SIMULATOR CORE\x1b[0m");
    println!("\x1b[36m=====================================================\x1b[0m");
    println!("  -> Servidor Local:    \x1b[32mhttp://localhost:{}\x1b[0m", config.port);
    println!("  -> Pasarela IoT LAN:  \x1b[33mhttp://{}:{}/iot/\x1b[0m", local_ip, config.port);
    println!("  -> API Endpoints:     \x1b[34mhttp://localhost:{}/api/compile\x1b[0m", config.port);
    println!("\x1b[36m=====================================================\x1b[0m\n");

    let listener = match tokio::net::TcpListener::bind(bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("\x1b[31m[ERROR] No se pudo vincular al puerto {}: {}\x1b[0m", config.port, e);
            eprintln!("Asegúrese de que no haya otra instancia de MCU Maker ejecutándose en este puerto.");
            std::process::exit(1);
        }
    };
    write_server_port_file(config.port);
    warmup.maybe_auto_start().await;
    warmup.spawn_idle_accelerator();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6
                    .to_ipv4_mapped()
                    .map(|v4| v4.is_loopback())
                    .unwrap_or(false)
        }
    }
}

fn is_iot_gateway_path(path: &str) -> bool {
    path == "/iot"
        || path.starts_with("/iot/")
        || path.starts_with("/gateway/")
        || path.starts_with("/api/gateway/")
}

fn requires_loopback_admin(method: &Method, path: &str) -> bool {
    if path.starts_with("/api/flash/")
        || path.starts_with("/api/serial-bridge/")
        || path == "/api/libraries/install"
        || path == "/api/libraries/uninstall"
        || path == "/api/cache/clear"
        || path == "/cache/clear"
        || path == "/api/warmup/start"
        || path == "/api/warmup/cancel"
    {
        return true;
    }
    if (path == "/api/config/wifi" || path == "/api/config/wifi/") && *method != Method::GET {
        return true;
    }
    false
}

fn is_api_protected_path(path: &str) -> bool {
    if is_iot_gateway_path(path) || path == "/health" || path == "/health/libcache" {
        return false;
    }
    path.starts_with("/api/")
        || path == "/compile"
        || path.starts_with("/compile/")
        || path == "/cache/clear"
        || path.starts_with("/simulation/ws/")
}

fn is_trusted_origin(origin: &str, request_host: Option<&str>) -> bool {
    let origin = origin.trim();
    if origin.starts_with("vscode-webview://")
        || origin.starts_with("tauri://")
        || origin.starts_with("app://")
    {
        return true;
    }
    let rest = if let Some(r) = origin.strip_prefix("http://") {
        r
    } else if let Some(r) = origin.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let host_only = if authority.starts_with('[') {
        authority
            .find(']')
            .map(|idx| &authority[..=idx])
            .unwrap_or(authority)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    if host_only.eq_ignore_ascii_case("localhost")
        || host_only == "127.0.0.1"
        || host_only == "[::1]"
        || host_only == "::1"
    {
        return true;
    }
    if let Some(req_host) = request_host {
        if authority.eq_ignore_ascii_case(req_host.trim()) {
            return true;
        }
    }
    false
}

async fn security_guard_middleware(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();

    if method == Method::OPTIONS || !is_api_protected_path(&path) {
        return next.run(req).await;
    }

    // 1. Cross-Origin / Drive-by Browser CSRF check when an Origin header is present
    if let Some(origin_val) = req.headers().get(header::ORIGIN) {
        let req_host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok());
        let trusted = origin_val
            .to_str()
            .map(|o| is_trusted_origin(o, req_host))
            .unwrap_or(false);
        if !trusted {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({
                    "success": false,
                    "detail": "Cross-origin request blocked by MCU Maker security policy (QA-SEC-005)",
                    "error": "Cross-origin request blocked by MCU Maker security policy"
                })),
            )
                .into_response();
        }
    }

    // 2. Host-administrative endpoints require a loopback client IP unless explicitly overridden
    if requires_loopback_admin(&method, &path) {
        let allow_remote = std::env::var("MCU_MAKER_ALLOW_REMOTE_ADMIN")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !allow_remote {
            if let Some(ConnectInfo(peer)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
                if !is_loopback_ip(peer.ip()) {
                    return (
                        StatusCode::FORBIDDEN,
                        axum::Json(serde_json::json!({
                            "success": false,
                            "detail": "Administrative host endpoint restricted to localhost (QA-SEC-005)",
                            "error": "Endpoint administrativo restringido a localhost por seguridad"
                        })),
                    )
                        .into_response();
                }
            }
        }
    }

    next.run(req).await
}

/// Lets `mcu-maker-ide-bridge` find the running server even when it isn't on port 8001.
fn write_server_port_file(port: u16) {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cache")));
    if let Some(dir) = base.map(|b| b.join("mcu-maker")) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("server.port"), port.to_string());
    }
}

async fn api_not_found() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({
            "detail": "API route not found"
        })),
    )
}

async fn health_check() -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "status": "healthy",
        "engine": "rust",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

async fn health_libcache() -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "status": "healthy",
        "overlay": "oss-rust"
    }))
}

fn resolve_safe_dist_file(dist_root: &std::path::Path, rel_path: &str) -> Option<std::path::PathBuf> {
    if rel_path.is_empty() || rel_path.contains('\0') {
        return None;
    }
    let rel = std::path::Path::new(rel_path);
    if rel.is_absolute() {
        return None;
    }
    for comp in rel.components() {
        if !matches!(comp, std::path::Component::Normal(_)) {
            return None;
        }
    }
    let canon_root = std::fs::canonicalize(dist_root).ok()?;
    let canon_target = std::fs::canonicalize(dist_root.join(rel)).ok()?;
    if canon_target.starts_with(&canon_root) && canon_target.is_file() {
        Some(canon_target)
    } else {
        None
    }
}

async fn handle_spa_fallback(
    State(state): State<AppState>,
    req: Request,
) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    if let Some(safe_target) = resolve_safe_dist_file(&state.config.frontend_dist, path) {
        if let Ok(content) = tokio::fs::read(&safe_target).await {
            let mime = mime_guess::from_path(&safe_target).first_or_octet_stream().to_string();
            return Response::builder()
                .header(header::CONTENT_TYPE, mime)
                .body(Body::from(content))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    }

    let index_file = state.config.frontend_dist.join("index.html");
    if index_file.is_file() {
        if let Ok(html) = tokio::fs::read_to_string(&index_file).await {
            return Html(html).into_response();
        }
    }

    Html(format!(
        r#"<!doctype html><html><head><title>MCU Maker Rust Core</title>
        <style>body{{background:#0b0f19;color:#e2e8f0;font-family:sans-serif;display:flex;min-height:100vh;margin:0;align-items:center;justify-content:center;text-align:center}}.box{{max-width:500px;padding:30px;background:#1e293b;border-radius:12px}}h1{{color:#22d3ee}}</style></head>
        <body><div class="box">
            <h1>MCU Maker Rust Engine</h1>
            <p>Servidor activo en el puerto <code>{}</code>.</p>
            <p>Para abrir el simulador, compila el frontend o abre el launcher.</p>
        </div></body></html>"#,
        state.config.port
    )).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_safe_dist_file_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let dist = dir.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "ok").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();

        assert!(resolve_safe_dist_file(&dist, "index.html").is_some());
        assert!(resolve_safe_dist_file(&dist, "../secret.txt").is_none());
        assert!(resolve_safe_dist_file(&dist, "..\\secret.txt").is_none());
        assert!(resolve_safe_dist_file(&dist, "").is_none());
    }

    #[test]
    fn test_trusted_origin_policy_blocks_external_csrf_and_allows_local_and_same_host() {
        assert!(is_trusted_origin("http://localhost:8001", Some("localhost:8001")));
        assert!(is_trusted_origin("http://localhost:5173", Some("127.0.0.1:8001")));
        assert!(is_trusted_origin("http://127.0.0.1:8001", Some("127.0.0.1:8001")));
        assert!(is_trusted_origin("http://[::1]:8001", Some("[::1]:8001")));
        assert!(is_trusted_origin("vscode-webview://1a2b3c4d", Some("127.0.0.1:8001")));
        // LAN Web IDE same-host access
        assert!(is_trusted_origin("http://192.168.1.10:8001", Some("192.168.1.10:8001")));
        // Untrusted third-party sites and sandboxed null origins must be blocked
        assert!(!is_trusted_origin("https://evil.example.com", Some("localhost:8001")));
        assert!(!is_trusted_origin("http://192.168.1.99:3000", Some("192.168.1.10:8001")));
        assert!(!is_trusted_origin("null", Some("localhost:8001")));
    }

    #[tokio::test]
    async fn test_security_guard_blocks_lan_admin_and_external_origin_but_allows_loopback() {
        use tower::ServiceExt;

        let router = Router::new()
            .route("/api/serial-bridge/ports", get(|| async { StatusCode::OK }))
            .route("/api/compile/start", post(|| async { StatusCode::OK }))
            .route("/iot/", get(|| async { StatusCode::OK }))
            .layer(middleware::from_fn(security_guard_middleware));

        // 1. Loopback client calling host-admin endpoint -> 200 OK
        let mut req_local = Request::builder()
            .method(Method::GET)
            .uri("/api/serial-bridge/ports")
            .body(Body::empty())
            .unwrap();
        req_local
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50123))));
        let res_local = router.clone().oneshot(req_local).await.unwrap();
        assert_eq!(res_local.status(), StatusCode::OK);

        // 2. LAN client calling host-admin endpoint -> 403 FORBIDDEN
        let mut req_lan_admin = Request::builder()
            .method(Method::GET)
            .uri("/api/serial-bridge/ports")
            .body(Body::empty())
            .unwrap();
        req_lan_admin
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 55], 50124))));
        let res_lan_admin = router.clone().oneshot(req_lan_admin).await.unwrap();
        assert_eq!(res_lan_admin.status(), StatusCode::FORBIDDEN);

        // 3. LAN client accessing /iot/ portal -> 200 OK
        let mut req_lan_iot = Request::builder()
            .method(Method::GET)
            .uri("/iot/")
            .header(header::ORIGIN, "https://any-mobile-browser.example")
            .body(Body::empty())
            .unwrap();
        req_lan_iot
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 55], 50125))));
        let res_lan_iot = router.clone().oneshot(req_lan_iot).await.unwrap();
        assert_eq!(res_lan_iot.status(), StatusCode::OK);

        // 4. Loopback browser drive-by CSRF from external site -> 403 FORBIDDEN
        let mut req_csrf = Request::builder()
            .method(Method::POST)
            .uri("/api/compile/start")
            .header(header::HOST, "localhost:8001")
            .header(header::ORIGIN, "https://evil-attacker.example")
            .body(Body::empty())
            .unwrap();
        req_csrf
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 50126))));
        let res_csrf = router.oneshot(req_csrf).await.unwrap();
        assert_eq!(res_csrf.status(), StatusCode::FORBIDDEN);
    }
}
