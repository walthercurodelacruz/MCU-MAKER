//! mcu-maker-ide-bridge — integración nativa de MCU Maker con Arduino IDE 2.x / arduino-cli.
//!
//! 100 % Rust, sin drivers de kernel (compatible con HVCI) y multiplataforma.
//! Implementa los protocolos oficiales de Arduino:
//!   * `discovery` : Pluggable Discovery v1  (las placas simuladas aparecen en Herramientas → Puerto)
//!   * `monitor`   : Pluggable Monitor v1    (Monitor Serie / Serial Plotter)
//!   * `upload`    : herramienta de subida   (Subir → firmware directo al simulador)
//!   * `install` / `uninstall` / `status` : registra la integración en el Arduino15 del usuario.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde_json::{json, Value};

const PROTOCOL: &str = "mcumaker";
const MARK_BEGIN: &str = "# >>> MCU Maker IDE bridge (auto) >>>";
const MARK_END: &str = "# <<< MCU Maker IDE bridge (auto) <<<";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    let code = match sub {
        "discovery" => {
            discovery();
            0
        }
        "monitor" => {
            monitor();
            0
        }
        "upload" => upload(rest),
        "install" => install_cmd(rest, true),
        "uninstall" => install_cmd(rest, false),
        "status" => status_cmd(rest),
        "--version" | "-V" | "version" => {
            println!("mcu-maker-ide-bridge {}", env!("CARGO_PKG_VERSION"));
            0
        }
        _ => {
            eprintln!(
                "mcu-maker-ide-bridge {}\nUso: discovery | monitor | upload [opciones] | install | uninstall | status [--json]",
                env!("CARGO_PKG_VERSION")
            );
            2
        }
    };
    std::process::exit(code);
}

// ── Cliente HTTP mínimo (sin dependencias) ───────────────────────────────────

fn server_addr() -> String {
    if let Ok(url) = std::env::var("MCU_MAKER_URL") {
        let u = url
            .trim()
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        if !u.is_empty() {
            return u;
        }
    }
    if let Some(dir) = port_file_dir() {
        if let Ok(p) = std::fs::read_to_string(dir.join("server.port")) {
            if let Ok(n) = p.trim().parse::<u16>() {
                return format!("127.0.0.1:{n}");
            }
        }
    }
    "127.0.0.1:8001".to_string()
}

fn port_file_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    base.map(|b| b.join("mcu-maker"))
}

fn http(method: &str, path: &str, body: Option<&str>) -> Result<(u16, String), String> {
    let addr = server_addr();
    let sock = addr
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("dirección inválida")?;
    let mut s = TcpStream::connect_timeout(&sock, Duration::from_millis(1500))
        .map_err(|_| format!("MCU Maker no está en ejecución ({addr})"))?;
    s.set_read_timeout(Some(Duration::from_secs(30))).ok();
    s.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    s.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("respuesta HTTP inválida")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("estado HTTP inválido")?;
    let mut payload = raw[split + 4..].to_vec();
    if head.to_lowercase().contains("transfer-encoding: chunked") {
        payload = dechunk(&payload);
    }
    Ok((status, String::from_utf8_lossy(&payload).to_string()))
}

fn dechunk(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let Some(nl) = data[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let size = usize::from_str_radix(
            String::from_utf8_lossy(&data[i..i + nl]).split(';').next().unwrap_or("0").trim(),
            16,
        )
        .unwrap_or(0);
        i += nl + 2;
        if size == 0 || i + size > data.len() {
            break;
        }
        out.extend_from_slice(&data[i..i + size]);
        i += size + 2;
    }
    out
}

fn fetch_ports() -> Vec<Value> {
    match http("GET", "/api/serial-bridge/ide-ports", None) {
        Ok((200, body)) => serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.get("ports").and_then(|p| p.as_array().cloned()))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

// ── Pluggable Discovery v1 ───────────────────────────────────────────────────

fn board_label(kind: &str) -> &'static str {
    match kind {
        "arduino-uno" => "Arduino Uno",
        "arduino-nano" => "Arduino Nano",
        "arduino-mega" => "Arduino Mega 2560",
        "esp32" => "ESP32 DevKit V1",
        "esp32-s3" => "ESP32-S3 DevKit",
        "esp32-c3" => "ESP32-C3 DevKit",
        _ => "Placa simulada",
    }
}

fn session_to_port(s: &Value) -> Option<Value> {
    let id = s.get("board_id")?.as_str()?;
    let kind = s.get("board_kind").and_then(|v| v.as_str()).unwrap_or("");
    let mut props = serde_json::Map::new();
    props.insert("board_id".into(), json!(id));
    props.insert("board_kind".into(), json!(kind));
    match kind {
        "arduino-uno" => {
            props.insert("vid".into(), json!("0x2341"));
            props.insert("pid".into(), json!("0x0043"));
        }
        "arduino-mega" => {
            props.insert("vid".into(), json!("0x2341"));
            props.insert("pid".into(), json!("0x0042"));
        }
        _ => {}
    }
    Some(json!({
        "address": format!("{PROTOCOL}://{id}"),
        "label": format!("MCU Maker - {} (simulada)", board_label(kind)),
        "protocol": PROTOCOL,
        "protocolLabel": "MCU Maker (USB virtual)",
        "properties": Value::Object(props),
        "hardwareId": id,
    }))
}

fn emit(out: &Arc<Mutex<std::io::Stdout>>, v: Value) {
    if let Ok(mut o) = out.lock() {
        let _ = writeln!(o, "{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        let _ = o.flush();
    }
}

fn discovery() {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let stop = Arc::new(AtomicBool::new(true));
    let generation = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let cmd = line.split_whitespace().next().unwrap_or("").to_uppercase();
        match cmd.as_str() {
            "HELLO" => emit(&out, json!({"eventType":"hello","message":"OK","protocolVersion":1})),
            "START" => emit(&out, json!({"eventType":"start","message":"OK"})),
            "LIST" => {
                let ports: Vec<Value> = fetch_ports().iter().filter_map(session_to_port).collect();
                emit(&out, json!({"eventType":"list","ports":ports}));
            }
            "START_SYNC" => {
                emit(&out, json!({"eventType":"start_sync","message":"OK"}));
                stop.store(false, Ordering::SeqCst);
                let my_gen = generation.fetch_add(1, Ordering::SeqCst) + 1;
                let (out2, stop2, gen2) = (out.clone(), stop.clone(), generation.clone());
                std::thread::spawn(move || {
                    let mut known: BTreeMap<String, Value> = BTreeMap::new();
                    while !stop2.load(Ordering::SeqCst) && gen2.load(Ordering::SeqCst) == my_gen {
                        let current: BTreeMap<String, Value> = fetch_ports()
                            .iter()
                            .filter_map(session_to_port)
                            .filter_map(|p| p.get("address").and_then(|a| a.as_str()).map(|a| (a.to_string(), p.clone())))
                            .collect();
                        for (addr, p) in &current {
                            if !known.contains_key(addr) {
                                emit(&out2, json!({"eventType":"add","port":p}));
                            }
                        }
                        for addr in known.keys() {
                            if !current.contains_key(addr) {
                                emit(&out2, json!({"eventType":"remove","port":{"address":addr,"protocol":PROTOCOL}}));
                            }
                        }
                        known = current;
                        std::thread::sleep(Duration::from_millis(900));
                    }
                });
            }
            "STOP" => {
                stop.store(true, Ordering::SeqCst);
                emit(&out, json!({"eventType":"stop","message":"OK"}));
            }
            "QUIT" => {
                stop.store(true, Ordering::SeqCst);
                emit(&out, json!({"eventType":"quit","message":"OK"}));
                return;
            }
            "" => {}
            _ => emit(&out, json!({"eventType":"command_error","error":true,"message":"Unknown command"})),
        }
    }
}

// ── Pluggable Monitor v1 ─────────────────────────────────────────────────────

struct MonitorConn {
    client: TcpStream,
    data: TcpStream,
    user_closed: Arc<AtomicBool>,
}

fn monitor_describe() -> Value {
    let bauds = [
        "300", "600", "1200", "2400", "4800", "9600", "19200", "38400", "57600", "74880", "115200",
        "230400", "250000", "460800", "500000", "921600", "1000000", "2000000",
    ];
    json!({
        "eventType": "describe",
        "message": "OK",
        "port_description": {
            "protocol": PROTOCOL,
            "configuration_parameters": {
                "baudrate": {
                    "label": "Baudrate",
                    "type": "enum",
                    "value": bauds,
                    "selected": "9600"
                }
            }
        }
    })
}

fn monitor() {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let mut conn: Option<MonitorConn> = None;
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let parts: Vec<&str> = line.split_whitespace().collect();
        let cmd = parts.first().map(|s| s.to_uppercase()).unwrap_or_default();
        match cmd.as_str() {
            "HELLO" => emit(&out, json!({"eventType":"hello","message":"OK","protocolVersion":1})),
            "DESCRIBE" => emit(&out, monitor_describe()),
            "CONFIGURE" => emit(&out, json!({"eventType":"configure","message":"OK"})),
            "OPEN" => {
                if conn.is_some() {
                    emit(&out, json!({"eventType":"open","error":true,"message":"Port already opened"}));
                    continue;
                }
                let (Some(client_addr), Some(port_addr)) = (parts.get(1), parts.get(2)) else {
                    emit(&out, json!({"eventType":"open","error":true,"message":"Invalid OPEN command"}));
                    continue;
                };
                match open_monitor(client_addr, port_addr, &out) {
                    Ok(c) => {
                        conn = Some(c);
                        emit(&out, json!({"eventType":"open","message":"OK"}));
                    }
                    Err(e) => emit(&out, json!({"eventType":"open","error":true,"message":e})),
                }
            }
            "CLOSE" => {
                if let Some(c) = conn.take() {
                    c.user_closed.store(true, Ordering::SeqCst);
                    let _ = c.client.shutdown(Shutdown::Both);
                    let _ = c.data.shutdown(Shutdown::Both);
                    emit(&out, json!({"eventType":"close","message":"OK"}));
                } else {
                    emit(&out, json!({"eventType":"close","error":true,"message":"Port already closed"}));
                }
            }
            "QUIT" => {
                if let Some(c) = conn.take() {
                    c.user_closed.store(true, Ordering::SeqCst);
                    let _ = c.client.shutdown(Shutdown::Both);
                    let _ = c.data.shutdown(Shutdown::Both);
                }
                emit(&out, json!({"eventType":"quit","message":"OK"}));
                return;
            }
            "" => {}
            _ => emit(&out, json!({"eventType":"command_error","error":true,"message":"Unknown command"})),
        }
    }
}

fn open_monitor(
    client_addr: &str,
    port_addr: &str,
    out: &Arc<Mutex<std::io::Stdout>>,
) -> Result<MonitorConn, String> {
    let board_id = port_addr.trim_start_matches(&format!("{PROTOCOL}://")).to_string();
    let ports = fetch_ports();
    let session = ports
        .iter()
        .find(|s| s.get("board_id").and_then(|v| v.as_str()) == Some(board_id.as_str()))
        .ok_or_else(|| "La placa ya no tiene el Modo Puente activo en MCU Maker".to_string())?;
    let data_addr = session
        .get("endpoint")
        .and_then(|v| v.as_str())
        .ok_or("La sesión no expone canal de datos")?;
    let data = TcpStream::connect(data_addr).map_err(|e| format!("No se pudo abrir el canal de datos: {e}"))?;
    let client = TcpStream::connect(client_addr).map_err(|e| format!("No se pudo conectar con el IDE: {e}"))?;
    let _ = data.set_nodelay(true);
    let _ = client.set_nodelay(true);
    let user_closed = Arc::new(AtomicBool::new(false));

    let pump = |mut from: TcpStream, mut to: TcpStream, other: TcpStream, from_clone: TcpStream, flag: Arc<AtomicBool>, out: Arc<Mutex<std::io::Stdout>>| {
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match from.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if to.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = other.shutdown(Shutdown::Both);
            let _ = from_clone.shutdown(Shutdown::Both);
            if !flag.swap(true, Ordering::SeqCst) {
                emit(&out, json!({"eventType":"port_closed","message":"El puerto virtual de MCU Maker se cerró"}));
            }
        });
    };
    // IDE -> simulador
    pump(
        client.try_clone().map_err(|e| e.to_string())?,
        data.try_clone().map_err(|e| e.to_string())?,
        data.try_clone().map_err(|e| e.to_string())?,
        client.try_clone().map_err(|e| e.to_string())?,
        user_closed.clone(),
        out.clone(),
    );
    // simulador -> IDE
    pump(
        data.try_clone().map_err(|e| e.to_string())?,
        client.try_clone().map_err(|e| e.to_string())?,
        client.try_clone().map_err(|e| e.to_string())?,
        data.try_clone().map_err(|e| e.to_string())?,
        user_closed.clone(),
        out.clone(),
    );
    Ok(MonitorConn { client, data, user_closed })
}

// ── Upload (Arduino IDE → Subir) ─────────────────────────────────────────────

fn parse_flags(args: &[String]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        if let Some(k) = args[i].strip_prefix("--") {
            if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                m.insert(k.to_string(), args[i + 1].clone());
                i += 2;
                continue;
            }
            m.insert(k.to_string(), String::new());
        }
        i += 1;
    }
    m
}

fn hex_data_bytes(hex: &str) -> usize {
    hex.lines()
        .filter_map(|l| {
            let l = l.trim().strip_prefix(':')?;
            if l.len() < 8 || &l[6..8] != "00" {
                return None;
            }
            usize::from_str_radix(&l[0..2], 16).ok()
        })
        .sum()
}

fn merge_esp32_flash(build: &Path, project: &str, boot_app0: Option<&str>, mcu: &str) -> Result<Vec<u8>, String> {
    let boot = std::fs::read(build.join(format!("{project}.bootloader.bin")))
        .map_err(|_| "No se encontró el bootloader compilado")?;
    let parts = std::fs::read(build.join(format!("{project}.partitions.bin")))
        .map_err(|_| "No se encontró la tabla de particiones compilada")?;
    let app = std::fs::read(build.join(format!("{project}.bin"))).map_err(|_| "No se encontró el binario de la aplicación")?;
    let zero_off = mcu != "esp32";
    let boot_off = if zero_off { 0 } else { 0x1000 };
    let size: usize = if mcu == "esp32s3" { 8 << 20 } else { 4 << 20 };
    let mut flash = vec![0xFFu8; size];
    let mut put = |off: usize, data: &[u8]| {
        let end = (off + data.len()).min(size);
        flash[off..end].copy_from_slice(&data[..end - off]);
    };
    put(boot_off, &boot);
    put(0x8000, &parts);
    if let Some(Ok(b)) = boot_app0.map(std::fs::read) {
        put(0xe000, &b);
    }
    put(0x10000, &app);
    Ok(flash)
}

fn upload(args: &[String]) -> i32 {
    let f = parse_flags(args);
    let port = f.get("port").cloned().unwrap_or_default();
    let board_id = port.trim_start_matches(&format!("{PROTOCOL}://")).to_string();
    let kind = f.get("kind").map(String::as_str).unwrap_or("hex");
    println!("MCU Maker: conectando con la placa simulada '{}'...", if board_id.is_empty() { "(auto)" } else { &board_id });

    let (format, content, size) = if kind == "esp32" {
        let build = PathBuf::from(f.get("build-path").cloned().unwrap_or_default());
        let project = f.get("project").cloned().unwrap_or_else(|| "sketch.ino".into());
        let mcu = f.get("mcu").cloned().unwrap_or_else(|| "esp32".into());
        let merged = build.join(format!("{project}.merged.bin"));
        let bytes = match std::fs::read(&merged) {
            Ok(b) => b,
            Err(_) => match merge_esp32_flash(&build, &project, f.get("boot-app0").map(String::as_str), &mcu) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("Error: {e}");
                    return 1;
                }
            },
        };
        let n = bytes.len();
        ("bin".to_string(), base64::engine::general_purpose::STANDARD.encode(bytes), n)
    } else {
        let file = f.get("file").cloned().unwrap_or_default();
        match std::fs::read_to_string(&file) {
            Ok(h) => {
                let n = hex_data_bytes(&h);
                ("hex".to_string(), h, n)
            }
            Err(e) => {
                eprintln!("Error: no se pudo leer '{file}': {e}");
                return 1;
            }
        }
    };

    println!("Enviando firmware ({:.1} KB)...", size as f64 / 1024.0);
    let body = json!({
        "board_id": if board_id.is_empty() { Value::Null } else { json!(board_id) },
        "format": format,
        "content": content,
        "byte_size": size,
    })
    .to_string();
    match http("POST", "/api/serial-bridge/direct-upload", Some(&body)) {
        Ok((200, resp)) => {
            let id = serde_json::from_str::<Value>(&resp)
                .ok()
                .and_then(|v| v.get("board_id").and_then(|b| b.as_str().map(String::from)))
                .unwrap_or(board_id);
            println!("Firmware cargado en '{id}'. La simulación se reinicia con el nuevo programa.");
            0
        }
        Ok((_, resp)) => {
            let msg = serde_json::from_str::<Value>(&resp)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str().map(String::from)))
                .unwrap_or(resp);
            eprintln!("Error: {msg}\nActiva el Modo Puente > Arduino IDE en la placa dentro de MCU Maker.");
            1
        }
        Err(e) => {
            eprintln!("Error: {e}\nAbre MCU Maker y activa el Modo Puente en la placa.");
            1
        }
    }
}

// ── Registro de la integración en Arduino15 ──────────────────────────────────

fn arduino15_dirs(args: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = args.get("data-dir") {
        v.push(PathBuf::from(d));
        return v;
    }
    if let Some(d) = std::env::var_os("ARDUINO_DIRECTORIES_DATA") {
        v.push(PathBuf::from(d));
    }
    #[cfg(windows)]
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        v.push(PathBuf::from(l).join("Arduino15"));
    }
    #[cfg(target_os = "macos")]
    if let Some(h) = std::env::var_os("HOME") {
        v.push(PathBuf::from(h).join("Library").join("Arduino15"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(h) = std::env::var_os("HOME") {
        v.push(PathBuf::from(h).join(".arduino15"));
    }
    v
}

/// (package, architecture, board ids, upload args)
fn targets() -> Vec<(&'static str, &'static str, &'static [&'static str])> {
    vec![
        ("arduino", "avr", &["uno", "nano", "mega"]),
        ("esp32", "esp32", &["esp32", "esp32s3", "esp32c3"]),
    ]
}

fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn platform_block(exe: &str, arch: &str) -> String {
    let upload = if arch == "avr" {
        format!("tools.mcumaker_upload.upload.pattern=\"{exe}\" upload --kind hex --port \"{{upload.port.address}}\" --file \"{{build.path}}/{{build.project_name}}.hex\"")
    } else {
        format!("tools.mcumaker_upload.upload.pattern=\"{exe}\" upload --kind esp32 --port \"{{upload.port.address}}\" --build-path \"{{build.path}}\" --project \"{{build.project_name}}\" --mcu \"{{build.mcu}}\" --boot-app0 \"{{runtime.platform.path}}/tools/partitions/boot_app0.bin\"")
    };
    format!(
        "{MARK_BEGIN}\npluggable_discovery.{PROTOCOL}.pattern=\"{exe}\" discovery\npluggable_monitor.pattern.{PROTOCOL}=\"{exe}\" monitor\ntools.mcumaker_upload.upload.protocol={PROTOCOL}\n{upload}\n{MARK_END}\n"
    )
}

fn boards_block(boards: &[&str]) -> String {
    let mut s = format!("{MARK_BEGIN}\n");
    for b in boards {
        s.push_str(&format!("{b}.upload.tool.{PROTOCOL}=mcumaker_upload\n"));
    }
    s.push_str(MARK_END);
    s.push('\n');
    s
}

fn strip_block(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for l in text.lines() {
        if l.trim() == MARK_BEGIN {
            skipping = true;
            continue;
        }
        if l.trim() == MARK_END {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn write_block(path: &Path, block: Option<&str>) -> std::io::Result<()> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut base = strip_block(&existing);
    if let Some(b) = block {
        if !base.is_empty() && !base.ends_with('\n') {
            base.push('\n');
        }
        base.push_str(b);
    }
    if base.trim().is_empty() {
        let _ = std::fs::remove_file(path);
        Ok(())
    } else {
        std::fs::write(path, base)
    }
}

fn platform_dirs(a15: &Path, pkg: &str, arch: &str) -> Vec<PathBuf> {
    let root = a15.join("packages").join(pkg).join("hardware").join(arch);
    std::fs::read_dir(&root)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.join("platform.txt").is_file())
                .collect()
        })
        .unwrap_or_default()
}

fn install_cmd(args: &[String], install: bool) -> i32 {
    let flags = parse_flags(args);
    let as_json = flags.contains_key("json");
    let exe = match std::env::current_exe() {
        Ok(p) => fwd(&p),
        Err(e) => return report(as_json, json!({"success":false,"error":e.to_string()})),
    };
    let mut touched = Vec::new();
    let mut errors = Vec::new();
    for a15 in arduino15_dirs(&flags) {
        for (pkg, arch, boards) in targets() {
            for dir in platform_dirs(&a15, pkg, arch) {
                let r1 = write_block(&dir.join("platform.local.txt"), install.then(|| platform_block(&exe, arch)).as_deref());
                let r2 = write_block(&dir.join("boards.local.txt"), install.then(|| boards_block(boards)).as_deref());
                match (r1, r2) {
                    (Ok(()), Ok(())) => touched.push(dir.to_string_lossy().to_string()),
                    (a, b) => errors.push(format!("{}: {:?} {:?}", dir.display(), a.err(), b.err())),
                }
            }
        }
    }
    let ok = errors.is_empty() && (!install || !touched.is_empty());
    let mut v = json!({"success":ok,"installed":install && !touched.is_empty(),"platforms":touched,"errors":errors});
    if install && touched.is_empty() {
        v["error"] = json!("No se encontró Arduino IDE 2.x con los cores 'Arduino AVR Boards' o 'esp32' instalados. Instálalos desde el Gestor de placas del IDE y vuelve a intentarlo.");
    }
    if ok && install {
        v["note"] = json!("Reinicia Arduino IDE si estaba abierto para detectar las placas de MCU Maker.");
    }
    report(as_json, v)
}

fn status_cmd(args: &[String]) -> i32 {
    let flags = parse_flags(args);
    let as_json = flags.contains_key("json");
    let mut found = Vec::new();
    let mut available = Vec::new();
    for a15 in arduino15_dirs(&flags) {
        for (pkg, arch, _) in targets() {
            for dir in platform_dirs(&a15, pkg, arch) {
                available.push(dir.to_string_lossy().to_string());
                let t = std::fs::read_to_string(dir.join("platform.local.txt")).unwrap_or_default();
                if t.contains(MARK_BEGIN) {
                    found.push(dir.to_string_lossy().to_string());
                }
            }
        }
    }
    report(
        as_json,
        json!({"success":true,"installed":!found.is_empty() && found.len() == available.len(),"platforms":found,"available":available,"ide_detected":!available.is_empty()}),
    )
}

fn report(as_json: bool, v: Value) -> i32 {
    let ok = v.get("success").and_then(|s| s.as_bool()).unwrap_or(false);
    if as_json {
        println!("{v}");
    } else {
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    }
    if ok { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_roundtrip_preserves_user_content() {
        let user = "foo=bar\n";
        let with = format!("{user}{}", platform_block("C:/x/bridge.exe", "avr"));
        assert!(with.contains("pluggable_discovery.mcumaker.pattern=\"C:/x/bridge.exe\" discovery"));
        assert_eq!(strip_block(&with), user);
    }

    #[test]
    fn hex_size_counts_data_records_only() {
        let h = ":040000000C94340000\n:00000001FF\n";
        assert_eq!(hex_data_bytes(h), 4);
    }

    #[test]
    fn session_maps_to_port() {
        let p = session_to_port(&json!({"board_id":"uno-1","board_kind":"arduino-uno"})).unwrap();
        assert_eq!(p["address"], "mcumaker://uno-1");
        assert_eq!(p["properties"]["vid"], "0x2341");
    }
}
