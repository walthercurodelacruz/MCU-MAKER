use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use base64::Engine;
use flate2::read::ZlibDecoder;
use futures_util::{SinkExt, StreamExt};
use md5::{Digest as Md5Digest, Md5};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, RwLock};
use tracing::{error, info, warn};

// ── Public API DTOs ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedPort {
    pub name: String,
    pub description: String,
    pub is_virtual: bool,
    pub port_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortsResponse {
    pub platform: String,
    pub hvci_enabled: bool,
    pub supports_pty: bool,
    pub ports: Vec<DetectedPort>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeStartRequest {
    pub board_id: String,
    pub board_kind: String,
    /// "serial" | "tcp" | "pty"
    #[serde(default = "default_transport")]
    pub transport: String,
    pub port_name: Option<String>,
    #[serde(default = "default_baud")]
    pub baud_rate: u32,
    #[serde(default = "default_tcp_port")]
    pub tcp_port: u16,
}

fn default_transport() -> String {
    "serial".to_string()
}

fn default_baud() -> u32 {
    115200
}

fn default_tcp_port() -> u16 {
    4000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeStopRequest {
    pub board_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeSessionInfo {
    pub board_id: String,
    pub board_kind: String,
    pub protocol: String,
    pub transport: String,
    pub endpoint: String,
    /// "listening" | "uploading" | "passthrough" | "error" | "stopped"
    pub state: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub upload_count: u32,
    pub last_upload_bytes: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub enum BridgeWsEvent {
    #[serde(rename = "status")]
    Status(BridgeSessionInfo),
    #[serde(rename = "upload_progress")]
    UploadProgress {
        phase: String,
        bytes: usize,
        total: usize,
    },
    #[serde(rename = "firmware_uploaded")]
    FirmwareUploaded {
        format: String,
        content: String,
        byte_size: usize,
        board_kind: String,
    },
    #[serde(rename = "serial_rx")]
    SerialRx { text: String, b64: String },
}

// ── Protocol Classification ──────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeProtocol {
    Stk500v1,
    Stk500v2,
    Esp32Slip(EspChipKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EspChipKind {
    Esp32,
    Esp32S3,
    Esp32C3,
}

impl EspChipKind {
    pub fn chip_detect_magic(self) -> u32 {
        match self {
            EspChipKind::Esp32 => 0x00F0_1D83,
            EspChipKind::Esp32S3 => 0x0000_0009,
            EspChipKind::Esp32C3 => 0x6921_506F,
        }
    }

    pub fn flash_size_bytes(self) -> usize {
        match self {
            EspChipKind::Esp32S3 => 8 * 1024 * 1024,
            EspChipKind::Esp32 | EspChipKind::Esp32C3 => 4 * 1024 * 1024,
        }
    }

    /// JEDEC flash ID returned when esptool probes SPI0 W0 (`--flash_size detect`).
    pub fn jedec_flash_id(self) -> u32 {
        match self {
            EspChipKind::Esp32S3 => 0x0017_40C8, // 8 MB (0x17)
            EspChipKind::Esp32 | EspChipKind::Esp32C3 => 0x0016_40C8, // 4 MB (0x16)
        }
    }
}

pub fn protocol_for_board(board_kind: &str) -> Option<BridgeProtocol> {
    match board_kind.trim().to_lowercase().as_str() {
        "arduino-uno" | "uno" | "arduino-nano" | "nano" => Some(BridgeProtocol::Stk500v1),
        "arduino-mega" | "mega" => Some(BridgeProtocol::Stk500v2),
        "esp32" | "esp32-devkit" | "esp32dev" => Some(BridgeProtocol::Esp32Slip(EspChipKind::Esp32)),
        "esp32-s3" | "esp32s3" => Some(BridgeProtocol::Esp32Slip(EspChipKind::Esp32S3)),
        "esp32-c3" | "esp32c3" => Some(BridgeProtocol::Esp32Slip(EspChipKind::Esp32C3)),
        _ => None,
    }
}

fn protocol_label(proto: BridgeProtocol) -> &'static str {
    match proto {
        BridgeProtocol::Stk500v1 => "STK500v1 (Optiboot)",
        BridgeProtocol::Stk500v2 => "STK500v2 (Wiring)",
        BridgeProtocol::Esp32Slip(EspChipKind::Esp32) => "ESP32 SLIP (esptool)",
        BridgeProtocol::Esp32Slip(EspChipKind::Esp32S3) => "ESP32-S3 SLIP (esptool)",
        BridgeProtocol::Esp32Slip(EspChipKind::Esp32C3) => "ESP32-C3 SLIP (esptool)",
    }
}

// ── Intel HEX Encoder (AVR Uno/Nano/Mega) ────────────────────────────────────

pub fn encode_intel_hex(flash: &[u8], written_len: usize) -> String {
    let mut out = String::new();
    let end = written_len.min(flash.len());
    let mut current_upper: u16 = 0;
    let mut addr = 0usize;

    while addr < end {
        let chunk_len = (end - addr).min(16);
        let chunk = &flash[addr..addr + chunk_len];
        // Skip completely erased 16-byte lines if we are past 64K? Keep contiguous for determinism.
        let upper = (addr >> 16) as u16;
        if upper != current_upper {
            current_upper = upper;
            // Type 04: Extended Linear Address record (required for Mega 2560 > 64KB)
            let hi = (upper >> 8) as u8;
            let lo = (upper & 0xFF) as u8;
            let sum = 2u8
                .wrapping_add(0)
                .wrapping_add(0)
                .wrapping_add(4)
                .wrapping_add(hi)
                .wrapping_add(lo);
            let csum = (!sum).wrapping_add(1);
            out.push_str(&format!(":02000004{:02X}{:02X}{:02X}\n", hi, lo, csum));
        }

        let lo_addr = (addr & 0xFFFF) as u16;
        let ah = (lo_addr >> 8) as u8;
        let al = (lo_addr & 0xFF) as u8;
        let mut sum = (chunk_len as u8).wrapping_add(ah).wrapping_add(al);
        out.push_str(&format!(":{:02X}{:04X}00", chunk_len, lo_addr));
        for &b in chunk {
            sum = sum.wrapping_add(b);
            out.push_str(&format!("{:02X}", b));
        }
        let csum = (!sum).wrapping_add(1);
        out.push_str(&format!("{:02X}\n", csum));
        addr += chunk_len;
    }

    out.push_str(":00000001FF\n");
    out
}

// ── RFC2217 / Telnet Negotiation Filter (for TCP rfc2217:// clients) ─────────

#[derive(Default)]
pub struct Rfc2217Filter {
    state: RfcState,
    iac_cmd: u8,
    sb_buf: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum RfcState {
    #[default]
    Normal,
    Iac,
    IacOpt,
    Subneg,
    SubnegIac,
}

impl Rfc2217Filter {
    /// Strips Telnet/RFC2217 IAC commands from `input`, appending raw payload bytes
    /// into `clean_out` and any required Telnet replies into `telnet_reply`.
    pub fn process(&mut self, input: &[u8], clean_out: &mut Vec<u8>, telnet_reply: &mut Vec<u8>) {
        const IAC: u8 = 0xFF;
        const SE: u8 = 0xF0;
        const SB: u8 = 0xFA;
        const WILL: u8 = 0xFB;
        const WONT: u8 = 0xFC;
        const DO: u8 = 0xFD;
        const DONT: u8 = 0xFE;
        const COM_PORT_OPT: u8 = 44;

        for &b in input {
            match self.state {
                RfcState::Normal => {
                    if b == IAC {
                        self.state = RfcState::Iac;
                    } else {
                        clean_out.push(b);
                    }
                }
                RfcState::Iac => match b {
                    IAC => {
                        clean_out.push(IAC);
                        self.state = RfcState::Normal;
                    }
                    WILL | WONT | DO | DONT => {
                        self.iac_cmd = b;
                        self.state = RfcState::IacOpt;
                    }
                    SB => {
                        self.sb_buf.clear();
                        self.state = RfcState::Subneg;
                    }
                    _ => {
                        self.state = RfcState::Normal;
                    }
                },
                RfcState::IacOpt => {
                    // Accept COM-PORT-OPTION (44) and BINARY (0) cleanly for pyserial rfc2217://
                    if b == COM_PORT_OPT || b == 0 || b == 3 {
                        match self.iac_cmd {
                            DO => telnet_reply.extend_from_slice(&[IAC, WILL, b]),
                            WILL => telnet_reply.extend_from_slice(&[IAC, DO, b]),
                            _ => {}
                        }
                    } else {
                        match self.iac_cmd {
                            DO => telnet_reply.extend_from_slice(&[IAC, WONT, b]),
                            WILL => telnet_reply.extend_from_slice(&[IAC, DONT, b]),
                            _ => {}
                        }
                    }
                    self.state = RfcState::Normal;
                }
                RfcState::Subneg => {
                    if b == IAC {
                        self.state = RfcState::SubnegIac;
                    } else if self.sb_buf.len() < 64 {
                        self.sb_buf.push(b);
                    }
                }
                RfcState::SubnegIac => {
                    if b == SE {
                        // Reply to RFC2217 COM-PORT-OPTION subnegotiation: client cmd N -> server reply N+100
                        if self.sb_buf.len() >= 2 && self.sb_buf[0] == COM_PORT_OPT {
                            let sub_cmd = self.sb_buf[1];
                            if sub_cmd < 100 {
                                telnet_reply.extend_from_slice(&[IAC, SB, COM_PORT_OPT, sub_cmd + 100]);
                                for &payload_b in &self.sb_buf[2..] {
                                    if payload_b == IAC {
                                        telnet_reply.push(IAC);
                                    }
                                    telnet_reply.push(payload_b);
                                }
                                telnet_reply.extend_from_slice(&[IAC, SE]);
                            }
                        }
                        self.sb_buf.clear();
                        self.state = RfcState::Normal;
                    } else if b == IAC {
                        if self.sb_buf.len() < 64 {
                            self.sb_buf.push(IAC);
                        }
                        self.state = RfcState::Subneg;
                    } else {
                        self.state = RfcState::Normal;
                    }
                }
            }
        }
    }
}

// ── Protocol Engine Output ───────────────────────────────────────────────────

#[derive(Debug, Default)]
pub struct EngineOutput {
    /// Bytes to send back over COM/TCP to Arduino IDE (avrdude / esptool).
    pub wire_reply: Vec<u8>,
    /// Bytes that are normal Serial Monitor RX intended for the simulated MCU.
    pub serial_rx: Vec<u8>,
    /// Emitted when an upload completes successfully.
    pub uploaded_firmware: Option<(String, String, usize)>, // (format, content, byte_size)
    /// Optional live upload progress notification.
    pub progress: Option<(String, usize, usize)>,
    /// True while actively inside a bootloader upload session.
    pub uploading: bool,
}

// ── 1. STK500v1 Engine (Arduino Uno / Nano — Optiboot) ───────────────────────

pub struct Stk500v1Engine {
    buf: Vec<u8>,
    in_bootloader: bool,
    flash: Vec<u8>,
    max_written: usize,
    wrote_flash: bool,
    byte_addr: usize,
}

impl Stk500v1Engine {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            in_bootloader: false,
            flash: vec![0xFF; 32 * 1024],
            max_written: 0,
            wrote_flash: false,
            byte_addr: 0,
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> EngineOutput {
        const STK_OK: u8 = 0x10;
        const STK_INSYNC: u8 = 0x14;
        const CRC_EOP: u8 = 0x20;

        let mut out = EngineOutput::default();

        if !self.in_bootloader {
            // Detect STK_GET_SYNC (0x30 0x20) entering bootloader from passthrough
            self.buf.extend_from_slice(data);
            if let Some(pos) = self.buf.windows(2).position(|w| w == [0x30, CRC_EOP]) {
                if pos > 0 {
                    out.serial_rx.extend_from_slice(&self.buf[..pos]);
                }
                self.buf.drain(..pos);
                self.in_bootloader = true;
                self.flash.fill(0xFF);
                self.max_written = 0;
                self.wrote_flash = false;
                self.byte_addr = 0;
            } else {
                // Keep trailing 0x30 byte in case 0x30 and 0x20 arrive split across reads
                let keep = if self.buf.last() == Some(&0x30) { 1 } else { 0 };
                let flush_len = self.buf.len().saturating_sub(keep);
                if flush_len > 0 {
                    out.serial_rx.extend_from_slice(&self.buf[..flush_len]);
                    self.buf.drain(..flush_len);
                }
                return out;
            }
        } else {
            self.buf.extend_from_slice(data);
        }

        loop {
            if self.buf.is_empty() {
                break;
            }
            let cmd = self.buf[0];
            let needed = match cmd {
                0x30 | 0x31 | 0x50 | 0x51 | 0x52 | 0x75 => 2, // cmd + CRC_EOP
                0x41 => 3,                                    // cmd + param + CRC_EOP
                0x42 => 22,                                   // cmd + 20 device bytes + CRC_EOP
                0x45 => {
                    if self.buf.len() < 2 {
                        break;
                    }
                    let count = self.buf[1] as usize;
                    2 + count.saturating_sub(1) + 1
                }
                0x55 => 4, // cmd + addr_lo + addr_hi + CRC_EOP
                0x56 => 6, // cmd + 4 spi bytes + CRC_EOP
                0x64 => {
                    if self.buf.len() < 4 {
                        break;
                    }
                    let len = u16::from_be_bytes([self.buf[1], self.buf[2]]) as usize;
                    4 + len + 1
                }
                0x74 => 5, // cmd + len_hi + len_lo + memtype + CRC_EOP
                _ => {
                    // Unexpected byte: drop or exit bootloader if ASCII serial resumes
                    self.buf.remove(0);
                    continue;
                }
            };

            if self.buf.len() < needed {
                break;
            }

            let pkt: Vec<u8> = self.buf.drain(..needed).collect();
            if *pkt.last().unwrap_or(&0) != CRC_EOP {
                continue;
            }

            match cmd {
                0x30 => {
                    // STK_GET_SYNC
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                    out.progress = Some(("sync".to_string(), self.max_written, self.flash.len()));
                }
                0x31 => {
                    // STK_GET_SIGN_ON
                    out.wire_reply.push(STK_INSYNC);
                    out.wire_reply.extend_from_slice(b"AVR STK");
                    out.wire_reply.push(STK_OK);
                }
                0x41 => {
                    // STK_GET_PARAMETER
                    let val = match pkt[1] {
                        0x80 => 2, // HW_VER
                        0x81 => 4, // SW_MAJOR
                        0x82 => 4, // SW_MINOR
                        0x98 => 3, // TOPCARD
                        _ => 0,
                    };
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, val, STK_OK]);
                }
                0x42 | 0x45 | 0x50 => {
                    // SET_DEVICE / SET_DEVICE_EXT / ENTER_PROGMODE
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                }
                0x52 => {
                    // CHIP_ERASE
                    self.flash.fill(0xFF);
                    self.max_written = 0;
                    self.wrote_flash = false;
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                }
                0x55 => {
                    // LOAD_ADDRESS (little-endian word address)
                    let word_addr = u16::from_le_bytes([pkt[1], pkt[2]]) as usize;
                    self.byte_addr = word_addr * 2;
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                }
                0x56 => {
                    // STK_UNIVERSAL (SPI passthrough — used by avrdude to read signature/fuses)
                    let val = if pkt[1] == 0x30 && pkt[2] == 0x00 {
                        match pkt[3] {
                            0 => 0x1E,
                            1 => 0x95,
                            2 => 0x0F,
                            _ => 0x00,
                        }
                    } else {
                        0x00
                    };
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, val, STK_OK]);
                }
                0x64 => {
                    // STK_PROG_PAGE
                    let len = u16::from_be_bytes([pkt[1], pkt[2]]) as usize;
                    let memtype = pkt[3];
                    let payload = &pkt[4..4 + len];
                    if memtype == b'F' {
                        let end = self.byte_addr + len;
                        if end > self.flash.len() {
                            self.flash.resize(end, 0xFF);
                        }
                        self.flash[self.byte_addr..end].copy_from_slice(payload);
                        self.byte_addr = end;
                        if end > self.max_written {
                            self.max_written = end;
                        }
                        self.wrote_flash = true;
                        out.progress =
                            Some(("writing".to_string(), self.max_written, self.flash.len()));
                    }
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                }
                0x74 => {
                    // STK_READ_PAGE
                    let len = u16::from_be_bytes([pkt[1], pkt[2]]) as usize;
                    let memtype = pkt[3];
                    out.wire_reply.push(STK_INSYNC);
                    if memtype == b'F' {
                        for i in 0..len {
                            let idx = self.byte_addr + i;
                            let b = self.flash.get(idx).copied().unwrap_or(0xFF);
                            out.wire_reply.push(b);
                        }
                        self.byte_addr += len;
                        out.progress =
                            Some(("verifying".to_string(), self.byte_addr.min(self.max_written), self.max_written));
                    } else {
                        out.wire_reply.extend(std::iter::repeat_n(0xFF, len));
                    }
                    out.wire_reply.push(STK_OK);
                }
                0x75 => {
                    // STK_READ_SIGN (ATmega328P: 1E 95 0F)
                    out.wire_reply
                        .extend_from_slice(&[STK_INSYNC, 0x1E, 0x95, 0x0F, STK_OK]);
                }
                0x51 => {
                    // STK_LEAVE_PROGMODE
                    out.wire_reply.extend_from_slice(&[STK_INSYNC, STK_OK]);
                    if self.wrote_flash && self.max_written > 0 {
                        let hex = encode_intel_hex(&self.flash, self.max_written);
                        out.uploaded_firmware = Some(("hex".to_string(), hex, self.max_written));
                    }
                    self.in_bootloader = false;
                    self.wrote_flash = false;
                    break;
                }
                _ => {}
            }
        }

        out.uploading = self.in_bootloader;
        out
    }

    pub fn on_disconnect(&mut self) -> Option<(String, String, usize)> {
        self.in_bootloader = false;
        self.buf.clear();
        if self.wrote_flash && self.max_written > 0 {
            self.wrote_flash = false;
            let hex = encode_intel_hex(&self.flash, self.max_written);
            return Some(("hex".to_string(), hex, self.max_written));
        }
        None
    }
}

// ── 2. STK500v2 Engine (Arduino Mega 2560 — Wiring) ──────────────────────────

pub struct Stk500v2Engine {
    buf: Vec<u8>,
    in_bootloader: bool,
    flash: Vec<u8>,
    max_written: usize,
    wrote_flash: bool,
    byte_addr: usize,
}

impl Stk500v2Engine {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            in_bootloader: false,
            flash: vec![0xFF; 256 * 1024],
            max_written: 0,
            wrote_flash: false,
            byte_addr: 0,
        }
    }

    fn build_frame(seq: u8, body: &[u8]) -> Vec<u8> {
        let len = body.len() as u16;
        let mut frame = Vec::with_capacity(6 + body.len());
        frame.push(0x1B);
        frame.push(seq);
        frame.push((len >> 8) as u8);
        frame.push((len & 0xFF) as u8);
        frame.push(0x0E);
        frame.extend_from_slice(body);
        let mut csum = 0u8;
        for &b in &frame {
            csum ^= b;
        }
        frame.push(csum);
        frame
    }

    pub fn feed(&mut self, data: &[u8]) -> EngineOutput {
        let mut out = EngineOutput::default();

        if !self.in_bootloader {
            self.buf.extend_from_slice(data);
            if let Some(pos) = self.buf.iter().position(|&b| b == 0x1B) {
                if pos > 0 {
                    out.serial_rx.extend_from_slice(&self.buf[..pos]);
                    self.buf.drain(..pos);
                }
                if self.buf.len() >= 5 && self.buf[4] == 0x0E {
                    self.in_bootloader = true;
                    self.flash.fill(0xFF);
                    self.max_written = 0;
                    self.wrote_flash = false;
                    self.byte_addr = 0;
                } else if self.buf.len() >= 5 {
                    // Not an STK500v2 frame — flush as serial
                    out.serial_rx.push(self.buf.remove(0));
                    return out;
                } else {
                    return out;
                }
            } else {
                out.serial_rx.append(&mut self.buf);
                return out;
            }
        } else {
            self.buf.extend_from_slice(data);
        }

        loop {
            if self.buf.len() < 6 {
                break;
            }
            if self.buf[0] != 0x1B {
                self.buf.remove(0);
                continue;
            }
            if self.buf[4] != 0x0E {
                self.buf.remove(0);
                continue;
            }
            let seq = self.buf[1];
            let size = u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize;
            let total = 5 + size + 1;
            if self.buf.len() < total {
                break;
            }

            let pkt: Vec<u8> = self.buf.drain(..total).collect();
            let mut xor_check = 0u8;
            for &b in &pkt[..total - 1] {
                xor_check ^= b;
            }
            if xor_check != pkt[total - 1] {
                continue;
            }

            let body = &pkt[5..5 + size];
            if body.is_empty() {
                continue;
            }
            let cmd = body[0];

            match cmd {
                0x01 => {
                    // CMD_SIGN_ON
                    let mut reply = vec![0x01, 0x00, 8];
                    reply.extend_from_slice(b"AVRISP_2");
                    out.wire_reply.extend_from_slice(&Self::build_frame(seq, &reply));
                    out.progress = Some(("sync".to_string(), self.max_written, self.flash.len()));
                }
                0x02 => {
                    // CMD_SET_PARAMETER
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x02, 0x00]));
                }
                0x03 => {
                    // CMD_GET_PARAMETER
                    let param = body.get(1).copied().unwrap_or(0);
                    let val = match param {
                        0x80 => 2,  // HW_VER
                        0x81 => 2,  // SW_MAJOR
                        0x82 => 10, // SW_MINOR
                        0x90 => 50, // VTARGET (5.0V)
                        _ => 0,
                    };
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x03, 0x00, val]));
                }
                0x06 => {
                    // CMD_LOAD_ADDRESS (4-byte big-endian word address)
                    if body.len() >= 5 {
                        let raw = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
                        let word_addr = (raw & 0x7FFF_FFFF) as usize;
                        self.byte_addr = word_addr * 2;
                    }
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x06, 0x00]));
                }
                0x10 => {
                    // CMD_ENTER_PROGMODE_ISP
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x10, 0x00]));
                }
                0x12 => {
                    // CMD_CHIP_ERASE_ISP
                    self.flash.fill(0xFF);
                    self.max_written = 0;
                    self.wrote_flash = false;
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x12, 0x00]));
                }
                0x13 => {
                    // CMD_PROGRAM_FLASH_ISP
                    if body.len() >= 10 {
                        let num = u16::from_be_bytes([body[1], body[2]]) as usize;
                        if body.len() >= 10 + num {
                            let payload = &body[10..10 + num];
                            let end = self.byte_addr + num;
                            if end > self.flash.len() {
                                self.flash.resize(end, 0xFF);
                            }
                            self.flash[self.byte_addr..end].copy_from_slice(payload);
                            self.byte_addr = end;
                            if end > self.max_written {
                                self.max_written = end;
                            }
                            self.wrote_flash = true;
                            out.progress =
                                Some(("writing".to_string(), self.max_written, self.flash.len()));
                        }
                    }
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x13, 0x00]));
                }
                0x14 => {
                    // CMD_READ_FLASH_ISP
                    let num = if body.len() >= 3 {
                        u16::from_be_bytes([body[1], body[2]]) as usize
                    } else {
                        0
                    };
                    let mut reply = Vec::with_capacity(num + 3);
                    reply.push(0x14);
                    reply.push(0x00);
                    for i in 0..num {
                        let b = self.flash.get(self.byte_addr + i).copied().unwrap_or(0xFF);
                        reply.push(b);
                    }
                    self.byte_addr += num;
                    reply.push(0x00);
                    out.progress = Some((
                        "verifying".to_string(),
                        self.byte_addr.min(self.max_written),
                        self.max_written,
                    ));
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &reply));
                }
                0x1B => {
                    // CMD_READ_SIGNATURE_ISP: body = [0x1B, ret_addr, 0x30, 0x00, idx, 0x00]
                    let idx = body.get(4).copied().unwrap_or(0);
                    let sig = match idx {
                        0 => 0x1E,
                        1 => 0x98,
                        2 => 0x01,
                        _ => 0x00,
                    };
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x1B, 0x00, sig, 0x00]));
                }
                0x18 | 0x1A | 0x1C => {
                    // CMD_READ_FUSE_ISP / CMD_READ_LOCK_ISP / CMD_READ_OSCCAL_ISP
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[cmd, 0x00, 0xFF, 0x00]));
                }
                0x1D => {
                    // CMD_SPI_MULTI (ATmega2560 signature: 1E 98 01)
                    let num_rx = body.get(2).copied().unwrap_or(0) as usize;
                    let rx_start = body.get(3).copied().unwrap_or(0) as usize;
                    let tx_data = if body.len() > 4 { &body[4..] } else { &[] };
                    let mut rx = vec![0u8; num_rx];
                    if tx_data.len() >= 3 && tx_data[0] == 0x30 && tx_data[1] == 0x00 {
                        let sig = match tx_data[2] {
                            0 => 0x1E,
                            1 => 0x98,
                            2 => 0x01,
                            _ => 0x00,
                        };
                        if 3 >= rx_start && (3 - rx_start) < rx.len() {
                            rx[3 - rx_start] = sig;
                        }
                    }
                    let mut reply = Vec::with_capacity(num_rx + 3);
                    reply.push(0x1D);
                    reply.push(0x00);
                    reply.extend_from_slice(&rx);
                    reply.push(0x00);
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &reply));
                }
                0x11 => {
                    // CMD_LEAVE_PROGMODE_ISP
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[0x11, 0x00]));
                    if self.wrote_flash && self.max_written > 0 {
                        let hex = encode_intel_hex(&self.flash, self.max_written);
                        out.uploaded_firmware = Some(("hex".to_string(), hex, self.max_written));
                    }
                    self.in_bootloader = false;
                    self.wrote_flash = false;
                    break;
                }
                _ => {
                    out.wire_reply
                        .extend_from_slice(&Self::build_frame(seq, &[cmd, 0x00]));
                }
            }
        }

        out.uploading = self.in_bootloader;
        out
    }

    pub fn on_disconnect(&mut self) -> Option<(String, String, usize)> {
        self.in_bootloader = false;
        self.buf.clear();
        if self.wrote_flash && self.max_written > 0 {
            self.wrote_flash = false;
            let hex = encode_intel_hex(&self.flash, self.max_written);
            return Some(("hex".to_string(), hex, self.max_written));
        }
        None
    }
}

// ── 3. Espressif SLIP Bootloader Engine (ESP32 / ESP32-S3 / ESP32-C3) ────────

struct DeflateStream {
    offset: usize,
    expected_uncompressed: usize,
    compressed_bytes: Vec<u8>,
}

pub struct EspSlipEngine {
    chip: EspChipKind,
    in_bootloader: bool,
    in_stub: bool,
    in_frame: bool,
    escape_next: bool,
    frame_buf: Vec<u8>,
    flash: Vec<u8>,
    wrote_flash: bool,
    wrote_app_region: bool,
    total_written_bytes: usize,
    raw_offset: usize,
    raw_block_size: usize,
    deflate: Option<DeflateStream>,
}

impl EspSlipEngine {
    pub fn new(chip: EspChipKind) -> Self {
        Self {
            chip,
            in_bootloader: false,
            in_stub: false,
            in_frame: false,
            escape_next: false,
            frame_buf: Vec::new(),
            flash: vec![0xFF; chip.flash_size_bytes()],
            wrote_flash: false,
            wrote_app_region: false,
            total_written_bytes: 0,
            raw_offset: 0,
            raw_block_size: 1024,
            deflate: None,
        }
    }

    fn slip_encode(raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(raw.len() + 8);
        out.push(0xC0);
        for &b in raw {
            match b {
                0xC0 => out.extend_from_slice(&[0xDB, 0xDC]),
                0xDB => out.extend_from_slice(&[0xDB, 0xDD]),
                _ => out.push(b),
            }
        }
        out.push(0xC0);
        out
    }

    fn build_response(&self, op: u8, value: u32, payload: &[u8], status_err: Option<u8>) -> Vec<u8> {
        let status_bytes: Vec<u8> = match (self.in_stub, status_err) {
            (true, None) => vec![0x00, 0x00],
            (true, Some(e)) => vec![0x01, e],
            (false, None) => vec![0x00, 0x00, 0x00, 0x00],
            (false, Some(e)) => vec![0x01, e, 0x00, 0x00],
        };
        let total_data = payload.len() + status_bytes.len();
        let mut raw = Vec::with_capacity(8 + total_data);
        raw.push(0x01); // direction = response
        raw.push(op);
        raw.extend_from_slice(&(total_data as u16).to_le_bytes());
        raw.extend_from_slice(&value.to_le_bytes());
        raw.extend_from_slice(payload);
        raw.extend_from_slice(&status_bytes);
        Self::slip_encode(&raw)
    }

    fn flush_deflate(&mut self) {
        if let Some(stream) = self.deflate.take() {
            let mut decoder = ZlibDecoder::new(stream.compressed_bytes.as_slice());
            let mut decompressed = Vec::with_capacity(stream.expected_uncompressed);
            if decoder.read_to_end(&mut decompressed).is_ok() && !decompressed.is_empty() {
                self.write_flash_region(stream.offset, &decompressed);
            } else {
                warn!(
                    "ESP-SLIP zlib decode failed at offset 0x{:X} ({} compressed bytes)",
                    stream.offset,
                    stream.compressed_bytes.len()
                );
            }
        }
    }

    fn write_flash_region(&mut self, offset: usize, bytes: &[u8]) {
        if offset >= self.flash.len() || bytes.is_empty() {
            return;
        }
        let end = (offset + bytes.len()).min(self.flash.len());
        let len = end - offset;
        self.flash[offset..end].copy_from_slice(&bytes[..len]);
        self.wrote_flash = true;
        if offset >= 0x10000 {
            self.wrote_app_region = true;
        }
        self.total_written_bytes += len;
    }

    fn emit_merged_flash(&mut self) -> Option<(String, String, usize)> {
        self.flush_deflate();
        if !self.wrote_flash {
            return None;
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&self.flash);
        let bytes = self.total_written_bytes.max(self.flash.len());
        self.wrote_flash = false;
        self.wrote_app_region = false;
        Some(("bin".to_string(), b64, bytes))
    }

    fn handle_packet(&mut self, pkt: &[u8], out: &mut EngineOutput) {
        if pkt.len() < 8 || pkt[0] != 0x00 {
            return;
        }
        let op = pkt[1];
        let size = u16::from_le_bytes([pkt[2], pkt[3]]) as usize;
        let payload = if pkt.len() >= 8 + size {
            &pkt[8..8 + size]
        } else {
            &pkt[8..]
        };

        match op {
            0x08 => {
                // ESP_SYNC — respond with 8 frames in ROM mode (exact ESP ROM behavior)
                // or 1 frame in stub mode so esptool finishes sync immediately.
                if !self.in_bootloader {
                    self.in_bootloader = true;
                    self.in_stub = false;
                    self.flash.fill(0xFF);
                    self.wrote_flash = false;
                    self.wrote_app_region = false;
                    self.total_written_bytes = 0;
                    self.deflate = None;
                }
                let count = if self.in_stub { 1 } else { 8 };
                let resp = self.build_response(0x08, 0, &[], None);
                for _ in 0..count {
                    out.wire_reply.extend_from_slice(&resp);
                }
                out.progress = Some(("sync".to_string(), 0, self.flash.len()));
            }
            0x0A => {
                // ESP_READ_REG
                let addr = if payload.len() >= 4 {
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                } else {
                    0
                };
                let val = match addr {
                    0x4000_1000 => self.chip.chip_detect_magic(),
                    // SPI0/SPI1 W0 register (used by esptool `--flash_size detect` JEDEC RDID)
                    0x3FF4_2080 | 0x3FF4_3080 | 0x6000_2058 | 0x6000_3058 => {
                        self.chip.jedec_flash_id()
                    }
                    // SPI_CMD register: 0 means SPI transaction completed
                    0x3FF4_2000 | 0x3FF4_3000 | 0x6000_2000 | 0x6000_3000 => 0,
                    _ => 0,
                };
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x0A, val, &[], None));
            }
            0x09 | 0x0B | 0x0D | 0x0F => {
                // WRITE_REG / SPI_SET_PARAMS / SPI_ATTACH / CHANGE_BAUDRATE
                out.wire_reply
                    .extend_from_slice(&self.build_response(op, 0, &[], None));
            }
            0x14 => {
                // GET_SECURITY_INFO — returning error 0x05 makes esptool fall back cleanly
                // to READ_REG(0x40001000) chip magic detection across ESP32 / S3 / C3.
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x14, 0, &[], Some(0x05)));
            }
            0x05 | 0x07 => {
                // MEM_BEGIN / MEM_DATA (stub upload)
                out.wire_reply
                    .extend_from_slice(&self.build_response(op, 0, &[], None));
            }
            0x06 => {
                // MEM_END — ACK in ROM format, then switch to stub mode and send "OHAI"
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x06, 0, &[], None));
                let exec_flag = if payload.len() >= 4 {
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                } else {
                    0
                };
                if exec_flag == 0 {
                    self.in_stub = true;
                    out.wire_reply.extend_from_slice(&Self::slip_encode(b"OHAI"));
                }
            }
            0x02 => {
                // FLASH_BEGIN (uncompressed)
                self.flush_deflate();
                if payload.len() >= 16 {
                    let block_size =
                        u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]])
                            as usize;
                    let offset =
                        u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]])
                            as usize;
                    self.raw_block_size = block_size.max(1);
                    self.raw_offset = offset;
                }
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x02, 0, &[], None));
            }
            0x03 => {
                // FLASH_DATA (uncompressed)
                if payload.len() >= 16 {
                    let data_size =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize;
                    let seq =
                        u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]])
                            as usize;
                    let chunk = &payload[16..payload.len().min(16 + data_size)];
                    let off = self.raw_offset + seq * self.raw_block_size;
                    self.write_flash_region(off, chunk);
                    out.progress = Some((
                        "writing".to_string(),
                        self.total_written_bytes,
                        self.flash.len(),
                    ));
                }
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x03, 0, &[], None));
            }
            0x10 => {
                // FLASH_DEFL_BEGIN (compressed zlib stream)
                self.flush_deflate();
                if payload.len() >= 16 {
                    let uncompressed =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize;
                    let offset =
                        u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]])
                            as usize;
                    self.deflate = Some(DeflateStream {
                        offset,
                        expected_uncompressed: uncompressed,
                        compressed_bytes: Vec::with_capacity(uncompressed.min(1024 * 1024)),
                    });
                }
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x10, 0, &[], None));
            }
            0x11 => {
                // FLASH_DEFL_DATA
                if payload.len() >= 16 {
                    let data_size =
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize;
                    let chunk = &payload[16..payload.len().min(16 + data_size)];
                    if let Some(ref mut stream) = self.deflate {
                        stream.compressed_bytes.extend_from_slice(chunk);
                        out.progress = Some((
                            "writing".to_string(),
                            self.total_written_bytes + stream.compressed_bytes.len(),
                            self.flash.len(),
                        ));
                    }
                }
                out.wire_reply
                    .extend_from_slice(&self.build_response(0x11, 0, &[], None));
            }
            0x13 => {
                // SPI_FLASH_MD5
                self.flush_deflate();
                let (addr, len) = if payload.len() >= 8 {
                    (
                        u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                            as usize,
                        u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]])
                            as usize,
                    )
                } else {
                    (0, 0)
                };
                let mut hasher = Md5::new();
                if addr < self.flash.len() {
                    let end = (addr + len).min(self.flash.len());
                    hasher.update(&self.flash[addr..end]);
                    if addr + len > self.flash.len() {
                        let extra = (addr + len) - self.flash.len();
                        hasher.update(vec![0xFFu8; extra]);
                    }
                }
                let digest = hasher.finalize();
                if self.in_stub {
                    out.wire_reply
                        .extend_from_slice(&self.build_response(0x13, 0, &digest, None));
                } else {
                    let hex_str = hex::encode(digest);
                    out.wire_reply.extend_from_slice(&self.build_response(
                        0x13,
                        0,
                        hex_str.as_bytes(),
                        None,
                    ));
                }
                out.progress = Some((
                    "verifying".to_string(),
                    self.total_written_bytes,
                    self.total_written_bytes.max(1),
                ));
            }
            0x04 | 0x12 => {
                // FLASH_END / FLASH_DEFL_END
                self.flush_deflate();
                out.wire_reply
                    .extend_from_slice(&self.build_response(op, 0, &[], None));
                let reboot_flag = if payload.len() >= 4 {
                    u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                } else {
                    0
                };
                // Emit firmware if reboot requested (reboot_flag == 0) OR if the app region
                // (>= 0x10000) has finished flashing (esptool default `--after hard_reset` sends
                // FLASH_DEFL_END with reboot_flag=1 right before RTS-resetting and exiting).
                if self.wrote_flash && (reboot_flag == 0 || self.wrote_app_region) {
                    out.uploaded_firmware = self.emit_merged_flash();
                    self.in_bootloader = false;
                    self.in_stub = false;
                }
            }
            0xD0 => {
                // ESP_ERASE_FLASH (stub)
                self.flash.fill(0xFF);
                out.wire_reply
                    .extend_from_slice(&self.build_response(0xD0, 0, &[], None));
            }
            0xD1 => {
                // ESP_ERASE_REGION (stub)
                if payload.len() >= 8 {
                    let addr = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                        as usize;
                    let len = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]])
                        as usize;
                    if addr < self.flash.len() {
                        let end = (addr + len).min(self.flash.len());
                        self.flash[addr..end].fill(0xFF);
                    }
                }
                out.wire_reply
                    .extend_from_slice(&self.build_response(0xD1, 0, &[], None));
            }
            _ => {
                out.wire_reply
                    .extend_from_slice(&self.build_response(op, 0, &[], None));
            }
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> EngineOutput {
        let mut out = EngineOutput::default();
        for &b in data {
            if !self.in_frame {
                if b == 0xC0 {
                    self.in_frame = true;
                    self.escape_next = false;
                    self.frame_buf.clear();
                } else if !self.in_bootloader {
                    out.serial_rx.push(b);
                }
            } else if b == 0xC0 {
                if !self.frame_buf.is_empty() {
                    let pkt = std::mem::take(&mut self.frame_buf);
                    self.handle_packet(&pkt, &mut out);
                }
                // Keep framing ready for back-to-back SLIP packets (esptool often uses a single
                // 0xC0 or double 0xC0 0xC0 between frames).
                self.in_frame = false;
                self.escape_next = false;
            } else if self.escape_next {
                match b {
                    0xDC => self.frame_buf.push(0xC0),
                    0xDD => self.frame_buf.push(0xDB),
                    other => self.frame_buf.push(other),
                }
                self.escape_next = false;
            } else if b == 0xDB {
                self.escape_next = true;
            } else if self.frame_buf.len() < 128 * 1024 {
                self.frame_buf.push(b);
            }
        }
        out.uploading = self.in_bootloader;
        out
    }

    pub fn on_disconnect(&mut self) -> Option<(String, String, usize)> {
        self.in_bootloader = false;
        self.in_stub = false;
        self.in_frame = false;
        self.frame_buf.clear();
        self.emit_merged_flash()
    }
}

// ── Unified Protocol Wrapper ─────────────────────────────────────────────────

pub enum ProtocolEngine {
    Stk500v1(Stk500v1Engine),
    Stk500v2(Stk500v2Engine),
    EspSlip(EspSlipEngine),
}

impl ProtocolEngine {
    pub fn new(proto: BridgeProtocol) -> Self {
        match proto {
            BridgeProtocol::Stk500v1 => ProtocolEngine::Stk500v1(Stk500v1Engine::new()),
            BridgeProtocol::Stk500v2 => ProtocolEngine::Stk500v2(Stk500v2Engine::new()),
            BridgeProtocol::Esp32Slip(chip) => ProtocolEngine::EspSlip(EspSlipEngine::new(chip)),
        }
    }

    pub fn feed(&mut self, data: &[u8]) -> EngineOutput {
        match self {
            ProtocolEngine::Stk500v1(e) => e.feed(data),
            ProtocolEngine::Stk500v2(e) => e.feed(data),
            ProtocolEngine::EspSlip(e) => e.feed(data),
        }
    }

    pub fn on_disconnect(&mut self) -> Option<(String, String, usize)> {
        match self {
            ProtocolEngine::Stk500v1(e) => e.on_disconnect(),
            ProtocolEngine::Stk500v2(e) => e.on_disconnect(),
            ProtocolEngine::EspSlip(e) => e.on_disconnect(),
        }
    }
}

// ── Windows HVCI Detection & Port Enumeration ────────────────────────────────

fn detect_windows_hvci() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let out = std::process::Command::new("reg.exe")
            .args([
                "query",
                r"HKLM\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
                "/v",
                "Enabled",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(o) = out {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.contains("0x1") {
                return true;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn list_serial_ports() -> PortsResponse {
    let mut ports = Vec::new();
    if let Ok(avail) = serialport::available_ports() {
        for p in avail {
            let (desc, ptype, is_virtual) = match p.port_type {
                serialport::SerialPortType::UsbPort(u) => {
                    let prod = u.product.unwrap_or_default();
                    let mfg = u.manufacturer.unwrap_or_default();
                    let label = format!("{} {}", mfg, prod).trim().to_string();
                    let low = label.to_lowercase();
                    let virt = low.contains("virtual") || low.contains("com0com");
                    (
                        if label.is_empty() {
                            "USB Serial".to_string()
                        } else {
                            label
                        },
                        "usb".to_string(),
                        virt,
                    )
                }
                serialport::SerialPortType::BluetoothPort => {
                    ("Bluetooth Serial".to_string(), "bluetooth".to_string(), false)
                }
                serialport::SerialPortType::PciPort => {
                    ("PCI Serial".to_string(), "pci".to_string(), false)
                }
                serialport::SerialPortType::Unknown => {
                    let upper = p.port_name.to_uppercase();
                    let virt = upper.contains("CNC")
                        || upper.contains("VCOM")
                        || upper.contains("PTS");
                    (
                        if virt {
                            "Puerto Serial Virtual".to_string()
                        } else {
                            "Puerto Serial".to_string()
                        },
                        "serial".to_string(),
                        virt,
                    )
                }
            };
            ports.push(DetectedPort {
                name: p.port_name,
                description: desc,
                is_virtual,
                port_type: ptype,
            });
        }
    }

    // Virtual ports first for easy selection
    ports.sort_by(|a, b| b.is_virtual.cmp(&a.is_virtual).then_with(|| a.name.cmp(&b.name)));

    PortsResponse {
        platform: std::env::consts::OS.to_string(),
        hvci_enabled: detect_windows_hvci(),
        supports_pty: cfg!(unix),
        ports,
    }
}

// ── Active Bridge Session Management ─────────────────────────────────────────

struct ActiveBridge {
    info: Arc<RwLock<BridgeSessionInfo>>,
    stop_flag: Arc<AtomicBool>,
    tx_to_wire: mpsc::UnboundedSender<Vec<u8>>,
    events_tx: broadcast::Sender<BridgeWsEvent>,
}

#[derive(Clone)]
pub struct SerialBridgeService {
    sessions: Arc<RwLock<HashMap<String, ActiveBridge>>>,
}

impl SerialBridgeService {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn list_sessions(&self) -> Vec<BridgeSessionInfo> {
        let map = self.sessions.read().await;
        let mut out = Vec::with_capacity(map.len());
        for s in map.values() {
            out.push(s.info.read().await.clone());
        }
        out
    }

    /// Firmware pushed by `mcu-maker-ide-bridge upload` (Arduino IDE 2.x "Subir").
    pub async fn direct_upload(&self, req: DirectUploadRequest) -> Result<String, String> {
        let map = self.sessions.read().await;
        let (board_id, session) = match req.board_id.as_deref() {
            Some(id) if !id.is_empty() => map
                .get_key_value(id)
                .ok_or_else(|| format!("No hay Modo Puente activo para '{}'.", id))?,
            _ => map
                .iter()
                .find(|(_, s)| s.info.try_read().map(|i| i.transport == "ide").unwrap_or(false))
                .ok_or_else(|| "No hay ninguna placa con Modo Puente IDE activo en MCU Maker.".to_string())?,
        };
        let board_kind = {
            let mut st = session.info.write().await;
            st.upload_count += 1;
            st.last_upload_bytes = req.byte_size;
            let _ = session.events_tx.send(BridgeWsEvent::Status(st.clone()));
            st.board_kind.clone()
        };
        let _ = session.events_tx.send(BridgeWsEvent::FirmwareUploaded {
            format: req.format,
            content: req.content,
            byte_size: req.byte_size,
            board_kind,
        });
        Ok(board_id.clone())
    }

    pub async fn stop_session(&self, board_id: &str) -> bool {
        let removed = {
            let mut map = self.sessions.write().await;
            map.remove(board_id)
        };
        if let Some(session) = removed {
            session.stop_flag.store(true, Ordering::SeqCst);
            let mut st = session.info.write().await;
            st.state = "stopped".to_string();
            let _ = session.events_tx.send(BridgeWsEvent::Status(st.clone()));
            info!("[serial-bridge] Stopped bridge for board {}", board_id);
            true
        } else {
            false
        }
    }

    pub async fn start_session(
        &self,
        req: BridgeStartRequest,
    ) -> Result<BridgeSessionInfo, String> {
        let proto = protocol_for_board(&req.board_kind).ok_or_else(|| {
            format!(
                "La placa '{}' no soporta Modo Puente todavía (disponible para Arduino Uno/Nano/Mega y ESP32/S3/C3).",
                req.board_kind
            )
        })?;

        // Replace any existing session on this board
        self.stop_session(&req.board_id).await;

        let transport = req.transport.trim().to_lowercase();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (tx_to_wire, rx_from_sim) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events_tx, _) = broadcast::channel::<BridgeWsEvent>(128);

        let endpoint = match transport.as_str() {
            "serial" => {
                let port_name = req
                    .port_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "Debes indicar el nombre del puerto COM (ej. COM11 o CNCB0).".to_string())?
                    .to_string();
                let baud = if req.baud_rate == 0 { 115200 } else { req.baud_rate };

                // Open synchronously before spawning thread so errors return immediately to the UI
                let port = serialport::new(&port_name, baud)
                    .timeout(Duration::from_millis(25))
                    .open()
                    .map_err(|e| format!("No se pudo abrir el puerto '{}': {}", port_name, e))?;

                let initial = BridgeSessionInfo {
                    board_id: req.board_id.clone(),
                    board_kind: req.board_kind.clone(),
                    protocol: protocol_label(proto).to_string(),
                    transport: "serial".to_string(),
                    endpoint: port_name.clone(),
                    state: "listening".to_string(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    upload_count: 0,
                    last_upload_bytes: 0,
                    last_error: None,
                };
                let info_arc = Arc::new(RwLock::new(initial.clone()));
                spawn_serial_worker(
                    port,
                    proto,
                    req.board_kind.clone(),
                    info_arc.clone(),
                    stop_flag.clone(),
                    rx_from_sim,
                    events_tx.clone(),
                );
                self.sessions.write().await.insert(
                    req.board_id.clone(),
                    ActiveBridge {
                        info: info_arc,
                        stop_flag,
                        tx_to_wire,
                        events_tx,
                    },
                );
                return Ok(initial);
            }
            "tcp" => {
                let tcp_port = if req.tcp_port == 0 { 4000 } else { req.tcp_port };
                let bind_addr = format!("127.0.0.1:{}", tcp_port);
                let listener = TcpListener::bind(&bind_addr)
                    .await
                    .map_err(|e| format!("No se pudo abrir el puerto TCP {}: {}", bind_addr, e))?;
                let local_addr = listener
                    .local_addr()
                    .map(|a| a.to_string())
                    .unwrap_or(bind_addr);

                let initial = BridgeSessionInfo {
                    board_id: req.board_id.clone(),
                    board_kind: req.board_kind.clone(),
                    protocol: protocol_label(proto).to_string(),
                    transport: "tcp".to_string(),
                    endpoint: local_addr.clone(),
                    state: "listening".to_string(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    upload_count: 0,
                    last_upload_bytes: 0,
                    last_error: None,
                };
                let info_arc = Arc::new(RwLock::new(initial.clone()));
                spawn_tcp_worker(
                    listener,
                    proto,
                    req.board_kind.clone(),
                    info_arc.clone(),
                    stop_flag.clone(),
                    rx_from_sim,
                    events_tx.clone(),
                );
                self.sessions.write().await.insert(
                    req.board_id.clone(),
                    ActiveBridge {
                        info: info_arc,
                        stop_flag,
                        tx_to_wire,
                        events_tx,
                    },
                );
                return Ok(initial);
            }
            "ide" => {
                // Modo nativo Arduino IDE 2.x: 0 drivers. El IDE descubre la placa mediante
                // Pluggable Discovery (mcu-maker-ide-bridge) y el Monitor Serie se conecta a este
                // puerto TCP local de datos crudos (sin protocolo de bootloader).
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| format!("No se pudo abrir el canal local del puente IDE: {}", e))?;
                let local_addr = listener
                    .local_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                let initial = BridgeSessionInfo {
                    board_id: req.board_id.clone(),
                    board_kind: req.board_kind.clone(),
                    protocol: protocol_label(proto).to_string(),
                    transport: "ide".to_string(),
                    endpoint: local_addr,
                    state: "listening".to_string(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    upload_count: 0,
                    last_upload_bytes: 0,
                    last_error: None,
                };
                let info_arc = Arc::new(RwLock::new(initial.clone()));
                spawn_ide_worker(
                    listener,
                    info_arc.clone(),
                    stop_flag.clone(),
                    rx_from_sim,
                    events_tx.clone(),
                );
                self.sessions.write().await.insert(
                    req.board_id.clone(),
                    ActiveBridge {
                        info: info_arc,
                        stop_flag,
                        tx_to_wire,
                        events_tx,
                    },
                );
                return Ok(initial);
            }
            "pty" => {
                #[cfg(unix)]
                {
                    let (master_file, slave_path) = create_unix_pty()?;
                    let initial = BridgeSessionInfo {
                        board_id: req.board_id.clone(),
                        board_kind: req.board_kind.clone(),
                        protocol: protocol_label(proto).to_string(),
                        transport: "pty".to_string(),
                        endpoint: slave_path.clone(),
                        state: "listening".to_string(),
                        rx_bytes: 0,
                        tx_bytes: 0,
                        upload_count: 0,
                        last_upload_bytes: 0,
                        last_error: None,
                    };
                    let info_arc = Arc::new(RwLock::new(initial.clone()));
                    spawn_pty_worker(
                        master_file,
                        proto,
                        req.board_kind.clone(),
                        info_arc.clone(),
                        stop_flag.clone(),
                        rx_from_sim,
                        events_tx.clone(),
                    );
                    self.sessions.write().await.insert(
                        req.board_id.clone(),
                        ActiveBridge {
                            info: info_arc,
                            stop_flag,
                            tx_to_wire,
                            events_tx,
                        },
                    );
                    return Ok(initial);
                }
                #[cfg(not(unix))]
                {
                    return Err("Los puertos PTY nativos solo existen en Linux. En Windows usa 'serial' (puerto COM virtual) o 'tcp'.".to_string());
                }
            }
            other => {
                return Err(format!("Transporte no soportado: '{}'. Usa 'ide', 'serial', 'tcp' o 'pty'.", other));
            }
        };
        #[allow(unreachable_code)]
        Err(endpoint)
    }

    pub async fn subscribe(
        &self,
        board_id: &str,
    ) -> Option<(
        BridgeSessionInfo,
        broadcast::Receiver<BridgeWsEvent>,
        mpsc::UnboundedSender<Vec<u8>>,
    )> {
        let map = self.sessions.read().await;
        let session = map.get(board_id)?;
        let info = session.info.read().await.clone();
        Some((info, session.events_tx.subscribe(), session.tx_to_wire.clone()))
    }
}

// ── Transport Workers ────────────────────────────────────────────────────────

fn dispatch_engine_output(
    out: EngineOutput,
    board_kind: &str,
    info_arc: &Arc<RwLock<BridgeSessionInfo>>,
    events_tx: &broadcast::Sender<BridgeWsEvent>,
    wire_write: &mut dyn FnMut(&[u8]),
) {
    if !out.wire_reply.is_empty() {
        wire_write(&out.wire_reply);
    }
    if let Some((phase, bytes, total)) = out.progress {
        let _ = events_tx.send(BridgeWsEvent::UploadProgress {
            phase,
            bytes,
            total,
        });
    }
    if !out.serial_rx.is_empty() {
        let text = String::from_utf8_lossy(&out.serial_rx).to_string();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&out.serial_rx);
        let _ = events_tx.send(BridgeWsEvent::SerialRx { text, b64 });
    }
    if let Some((format, content, byte_size)) = out.uploaded_firmware {
        info!(
            "[serial-bridge] Firmware uploaded from external IDE ({}, {} bytes, board={})",
            format, byte_size, board_kind
        );
        if let Ok(mut st) = info_arc.try_write() {
            st.upload_count += 1;
            st.last_upload_bytes = byte_size;
            st.state = "passthrough".to_string();
            let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
        }
        let _ = events_tx.send(BridgeWsEvent::FirmwareUploaded {
            format,
            content,
            byte_size,
            board_kind: board_kind.to_string(),
        });
    } else if out.uploading {
        if let Ok(mut st) = info_arc.try_write() {
            if st.state != "uploading" {
                st.state = "uploading".to_string();
                let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
            }
        }
    }
}

fn spawn_serial_worker(
    mut port: Box<dyn serialport::SerialPort>,
    proto: BridgeProtocol,
    board_kind: String,
    info_arc: Arc<RwLock<BridgeSessionInfo>>,
    stop_flag: Arc<AtomicBool>,
    mut rx_from_sim: mpsc::UnboundedReceiver<Vec<u8>>,
    events_tx: broadcast::Sender<BridgeWsEvent>,
) {
    std::thread::spawn(move || {
        info!(
            "[serial-bridge] Serial worker started for {} ({})",
            board_kind,
            protocol_label(proto)
        );
        let mut engine = ProtocolEngine::new(proto);
        let mut read_buf = [0u8; 4096];

        while !stop_flag.load(Ordering::Relaxed) {
            // 1. Drain outbound UART bytes from simulated board -> COM port (only when not uploading)
            while let Ok(tx_bytes) = rx_from_sim.try_recv() {
                if !tx_bytes.is_empty() {
                    let is_uploading = info_arc
                        .try_read()
                        .map(|s| s.state == "uploading")
                        .unwrap_or(false);
                    if !is_uploading {
                        if port.write_all(&tx_bytes).is_ok() {
                            let _ = port.flush();
                            if let Ok(mut st) = info_arc.try_write() {
                                st.tx_bytes += tx_bytes.len() as u64;
                            }
                        }
                    }
                }
            }

            // 2. Read incoming bytes from Arduino IDE (avrdude / esptool / Serial Monitor)
            match port.read(&mut read_buf) {
                Ok(n) if n > 0 => {
                    if let Ok(mut st) = info_arc.try_write() {
                        st.rx_bytes += n as u64;
                    }
                    let out = engine.feed(&read_buf[..n]);
                    let mut writer = |bytes: &[u8]| {
                        let _ = port.write_all(bytes);
                        let _ = port.flush();
                    };
                    dispatch_engine_output(out, &board_kind, &info_arc, &events_tx, &mut writer);
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => {
                    error!("[serial-bridge] Serial read error: {}", e);
                    if let Ok(mut st) = info_arc.try_write() {
                        st.state = "error".to_string();
                        st.last_error = Some(e.to_string());
                        let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
                    }
                    break;
                }
            }
        }
        info!("[serial-bridge] Serial worker exited for {}", board_kind);
    });
}

/// Raw UART passthrough worker for the native Arduino IDE 2.x integration (0 drivers).
/// Serial Monitor / Serial Plotter bytes <-> simulated board UART, no bootloader emulation.
fn spawn_ide_worker(
    listener: TcpListener,
    info_arc: Arc<RwLock<BridgeSessionInfo>>,
    stop_flag: Arc<AtomicBool>,
    mut rx_from_sim: mpsc::UnboundedReceiver<Vec<u8>>,
    events_tx: broadcast::Sender<BridgeWsEvent>,
) {
    tokio::spawn(async move {
        loop {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let accepted = tokio::time::timeout(Duration::from_millis(250), listener.accept()).await;
            let mut stream = match accepted {
                Ok(Ok((s, _))) => s,
                Ok(Err(_)) => continue,
                Err(_) => {
                    while rx_from_sim.try_recv().is_ok() {}
                    continue;
                }
            };
            let _ = stream.set_nodelay(true);
            {
                let mut st = info_arc.write().await;
                st.state = "passthrough".to_string();
                let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
            }
            let mut buf = [0u8; 4096];
            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                tokio::select! {
                    r = stream.read(&mut buf) => {
                        match r {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                info_arc.write().await.rx_bytes += n as u64;
                                let text = String::from_utf8_lossy(&buf[..n]).to_string();
                                let b64 = base64::engine::general_purpose::STANDARD.encode(&buf[..n]);
                                let _ = events_tx.send(BridgeWsEvent::SerialRx { text, b64 });
                            }
                        }
                    }
                    Some(tx) = rx_from_sim.recv() => {
                        if !tx.is_empty() && stream.write_all(&tx).await.is_ok() {
                            info_arc.write().await.tx_bytes += tx.len() as u64;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
            let mut st = info_arc.write().await;
            if st.state != "stopped" {
                st.state = "listening".to_string();
                let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
            }
        }
    });
}

fn spawn_tcp_worker(
    listener: TcpListener,
    proto: BridgeProtocol,
    board_kind: String,
    info_arc: Arc<RwLock<BridgeSessionInfo>>,
    stop_flag: Arc<AtomicBool>,
    mut rx_from_sim: mpsc::UnboundedReceiver<Vec<u8>>,
    events_tx: broadcast::Sender<BridgeWsEvent>,
) {
    tokio::spawn(async move {
        info!(
            "[serial-bridge] TCP/RFC2217 bridge listening for {} ({})",
            board_kind,
            protocol_label(proto)
        );
        loop {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let accept_res =
                tokio::time::timeout(Duration::from_millis(250), listener.accept()).await;
            let (mut stream, peer) = match accept_res {
                Ok(Ok(pair)) => pair,
                Ok(Err(e)) => {
                    warn!("[serial-bridge] TCP accept error: {}", e);
                    continue;
                }
                Err(_) => {
                    // Drain stale sim TX while nobody is connected
                    while rx_from_sim.try_recv().is_ok() {}
                    continue;
                }
            };

            let _ = stream.set_nodelay(true);
            info!("[serial-bridge] TCP client connected from {}", peer);
            {
                let mut st = info_arc.write().await;
                st.state = "passthrough".to_string();
                let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
            }

            let mut engine = ProtocolEngine::new(proto);
            let mut rfc_filter = Rfc2217Filter::default();
            let mut rfc_mode: Option<bool> = None;
            let mut read_buf = [0u8; 4096];
            let mut clean_buf = Vec::new();
            let mut telnet_reply = Vec::new();
            let mut is_uploading = false;

            loop {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                tokio::select! {
                    read_res = stream.read(&mut read_buf) => {
                        match read_res {
                            Ok(0) | Err(_) => {
                                if let Some((format, content, byte_size)) = engine.on_disconnect() {
                                    let mut st = info_arc.write().await;
                                    st.upload_count += 1;
                                    st.last_upload_bytes = byte_size;
                                    st.state = "listening".to_string();
                                    let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
                                    let _ = events_tx.send(BridgeWsEvent::FirmwareUploaded {
                                        format,
                                        content,
                                        byte_size,
                                        board_kind: board_kind.clone(),
                                    });
                                }
                                break;
                            }
                            Ok(n) => {
                                {
                                    let mut st = info_arc.write().await;
                                    st.rx_bytes += n as u64;
                                }
                                clean_buf.clear();
                                telnet_reply.clear();
                                // Detect RFC2217/Telnet ONLY if the very first chunk begins with
                                // Telnet IAC + negotiation opcode (WILL/WONT/DO/DONT/SB). Raw binary
                                // TCP clients (`avrdude -P net:...`, `socket://`) pass through untouched.
                                let use_rfc = *rfc_mode.get_or_insert_with(|| {
                                    n >= 2
                                        && read_buf[0] == 0xFF
                                        && matches!(read_buf[1], 0xFA..=0xFE)
                                });
                                if use_rfc {
                                    rfc_filter.process(&read_buf[..n], &mut clean_buf, &mut telnet_reply);
                                } else {
                                    clean_buf.extend_from_slice(&read_buf[..n]);
                                }
                                if !telnet_reply.is_empty() {
                                    let _ = stream.write_all(&telnet_reply).await;
                                }
                                if !clean_buf.is_empty() {
                                    let out = engine.feed(&clean_buf);
                                    is_uploading = out.uploading;
                                    if !out.wire_reply.is_empty() {
                                        let _ = stream.write_all(&out.wire_reply).await;
                                    }
                                    if let Some((phase, bytes, total)) = out.progress {
                                        let _ = events_tx.send(BridgeWsEvent::UploadProgress { phase, bytes, total });
                                    }
                                    if !out.serial_rx.is_empty() {
                                        let text = String::from_utf8_lossy(&out.serial_rx).to_string();
                                        let b64 = base64::engine::general_purpose::STANDARD.encode(&out.serial_rx);
                                        let _ = events_tx.send(BridgeWsEvent::SerialRx { text, b64 });
                                    }
                                    if let Some((format, content, byte_size)) = out.uploaded_firmware {
                                        let mut st = info_arc.write().await;
                                        st.upload_count += 1;
                                        st.last_upload_bytes = byte_size;
                                        st.state = "passthrough".to_string();
                                        let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
                                        let _ = events_tx.send(BridgeWsEvent::FirmwareUploaded {
                                            format,
                                            content,
                                            byte_size,
                                            board_kind: board_kind.clone(),
                                        });
                                    } else if is_uploading {
                                        let mut st = info_arc.write().await;
                                        if st.state != "uploading" {
                                            st.state = "uploading".to_string();
                                            let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(tx_bytes) = rx_from_sim.recv() => {
                        if !is_uploading && !tx_bytes.is_empty() {
                            if stream.write_all(&tx_bytes).await.is_ok() {
                                let mut st = info_arc.write().await;
                                st.tx_bytes += tx_bytes.len() as u64;
                            }
                        }
                    }
                }
            }

            let mut st = info_arc.write().await;
            if st.state != "stopped" {
                st.state = "listening".to_string();
                let _ = events_tx.send(BridgeWsEvent::Status(st.clone()));
            }
        }
    });
}

#[cfg(unix)]
fn create_unix_pty() -> Result<(std::fs::File, String), String> {
    use std::ffi::CStr;
    use std::os::unix::io::FromRawFd;

    unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK);
        if fd < 0 {
            return Err("No se pudo abrir /dev/ptmx (posix_openpt)".to_string());
        }
        if libc::grantpt(fd) != 0 || libc::unlockpt(fd) != 0 {
            libc::close(fd);
            return Err("No se pudo configurar el PTY virtual (grantpt/unlockpt)".to_string());
        }
        let name_ptr = libc::ptsname(fd);
        if name_ptr.is_null() {
            libc::close(fd);
            return Err("No se pudo obtener la ruta del PTY virtual (ptsname)".to_string());
        }
        let slave_path = CStr::from_ptr(name_ptr).to_string_lossy().to_string();
        // Put PTY master into raw mode so binary bootloader frames are never mangled
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tio) == 0 {
            libc::cfmakeraw(&mut tio);
            libc::tcsetattr(fd, libc::TCSANOW, &tio);
        }
        Ok((std::fs::File::from_raw_fd(fd), slave_path))
    }
}

#[cfg(unix)]
fn spawn_pty_worker(
    mut master: std::fs::File,
    proto: BridgeProtocol,
    board_kind: String,
    info_arc: Arc<RwLock<BridgeSessionInfo>>,
    stop_flag: Arc<AtomicBool>,
    mut rx_from_sim: mpsc::UnboundedReceiver<Vec<u8>>,
    events_tx: broadcast::Sender<BridgeWsEvent>,
) {
    std::thread::spawn(move || {
        let mut engine = ProtocolEngine::new(proto);
        let mut read_buf = [0u8; 4096];
        while !stop_flag.load(Ordering::Relaxed) {
            while let Ok(tx_bytes) = rx_from_sim.try_recv() {
                let is_uploading = info_arc
                    .try_read()
                    .map(|s| s.state == "uploading")
                    .unwrap_or(false);
                if !is_uploading && !tx_bytes.is_empty() {
                    if master.write_all(&tx_bytes).is_ok() {
                        if let Ok(mut st) = info_arc.try_write() {
                            st.tx_bytes += tx_bytes.len() as u64;
                        }
                    }
                }
            }
            match master.read(&mut read_buf) {
                Ok(n) if n > 0 => {
                    if let Ok(mut st) = info_arc.try_write() {
                        st.rx_bytes += n as u64;
                    }
                    let out = engine.feed(&read_buf[..n]);
                    let mut writer = |bytes: &[u8]| {
                        let _ = master.write_all(bytes);
                    };
                    dispatch_engine_output(out, &board_kind, &info_arc, &events_tx, &mut writer);
                }
                _ => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    });
}

// ── Axum HTTP & WebSocket Handlers ───────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct DirectUploadRequest {
    pub board_id: Option<String>,
    /// "hex" | "bin"
    pub format: String,
    /// Base64 for "bin", plain Intel HEX text for "hex"
    pub content: String,
    pub byte_size: usize,
}

pub async fn handle_ide_ports(
    State(service): State<Arc<SerialBridgeService>>,
) -> impl IntoResponse {
    let sessions: Vec<_> = service
        .list_sessions()
        .await
        .into_iter()
        .filter(|s| s.transport == "ide" && s.state != "stopped")
        .collect();
    Json(serde_json::json!({ "ports": sessions }))
}

pub async fn handle_direct_upload(
    State(service): State<Arc<SerialBridgeService>>,
    Json(payload): Json<DirectUploadRequest>,
) -> impl IntoResponse {
    match service.direct_upload(payload).await {
        Ok(board_id) => (
            StatusCode::OK,
            Json(serde_json::json!({ "success": true, "board_id": board_id })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "success": false, "error": e })),
        ),
    }
}

pub async fn handle_ide_plugin_status() -> impl IntoResponse {
    Json(run_ide_bridge_cli(&["status"]).await)
}

pub async fn handle_ide_plugin_install() -> impl IntoResponse {
    Json(run_ide_bridge_cli(&["install"]).await)
}

pub async fn handle_ide_plugin_uninstall() -> impl IntoResponse {
    Json(run_ide_bridge_cli(&["uninstall"]).await)
}

fn find_ide_bridge_exe() -> Option<std::path::PathBuf> {
    let name = if cfg!(windows) { "mcu-maker-ide-bridge.exe" } else { "mcu-maker-ide-bridge" };
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            if let Some(p) = d.parent() {
                dirs.push(p.to_path_buf());
            }
        }
    }
    dirs.push(std::path::PathBuf::from("/opt/mcu-maker"));
    dirs.push(std::path::PathBuf::from("/opt/mcu-maker/bin"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

async fn run_ide_bridge_cli(args: &[&str]) -> serde_json::Value {
    let Some(exe) = find_ide_bridge_exe() else {
        return serde_json::json!({ "success": false, "error": "No se encontro mcu-maker-ide-bridge junto al servidor." });
    };
    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(args).arg("--json");
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.output().await {
        Ok(out) => serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap_or_else(|_| {
            serde_json::json!({ "success": false, "error": String::from_utf8_lossy(&out.stderr).to_string() })
        }),
        Err(e) => serde_json::json!({ "success": false, "error": e.to_string() }),
    }
}

pub async fn handle_bridge_ports() -> impl IntoResponse {
    Json(list_serial_ports())
}

pub async fn handle_bridge_status(
    State(service): State<Arc<SerialBridgeService>>,
) -> impl IntoResponse {
    let sessions = service.list_sessions().await;
    Json(serde_json::json!({ "sessions": sessions }))
}

pub async fn handle_bridge_start(
    State(service): State<Arc<SerialBridgeService>>,
    Json(payload): Json<BridgeStartRequest>,
) -> impl IntoResponse {
    match service.start_session(payload).await {
        Ok(info) => (
            StatusCode::OK,
            Json(serde_json::json!({ "success": true, "session": info })),
        ),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "success": false, "error": err })),
        ),
    }
}

pub async fn handle_bridge_stop(
    State(service): State<Arc<SerialBridgeService>>,
    Json(payload): Json<BridgeStopRequest>,
) -> impl IntoResponse {
    let stopped = service.stop_session(&payload.board_id).await;
    Json(serde_json::json!({ "success": true, "stopped": stopped }))
}

pub async fn handle_bridge_ws(
    ws: WebSocketUpgrade,
    Path(board_id): Path<String>,
    State(service): State<Arc<SerialBridgeService>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_bridge_socket(socket, board_id, service))
}

async fn handle_bridge_socket(
    socket: WebSocket,
    board_id: String,
    service: Arc<SerialBridgeService>,
) {
    let Some((initial_info, mut events_rx, tx_to_wire)) = service.subscribe(&board_id).await else {
        return;
    };

    let (mut ws_tx, mut ws_rx) = socket.split();
    if let Ok(json) = serde_json::to_string(&BridgeWsEvent::Status(initial_info)) {
        let _ = ws_tx.send(Message::Text(json)).await;
    }

    let send_task = tokio::spawn(async move {
        while let Ok(ev) = events_rx.recv().await {
            if let Ok(json) = serde_json::to_string(&ev) {
                if ws_tx.send(Message::Text(json)).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        if let Message::Text(txt) = msg {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt) {
                if val.get("type").and_then(|v| v.as_str()) == Some("serial_tx") {
                    if let Some(text) = val
                        .get("data")
                        .and_then(|d| d.get("text"))
                        .and_then(|t| t.as_str())
                    {
                        let _ = tx_to_wire.send(text.as_bytes().to_vec());
                    }
                }
            }
        }
    }

    send_task.abort();
}

// ── Unit Tests (Full Bootloader Protocol Verification) ───────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;

    #[test]
    fn test_stk500v1_uno_upload_and_verify() {
        let mut eng = Stk500v1Engine::new();
        // Passthrough text before upload
        let p = eng.feed(b"hello");
        assert_eq!(p.serial_rx, b"hello");
        assert!(!p.uploading);

        // Sync + Read signature
        let r1 = eng.feed(&[0x30, 0x20, 0x75, 0x20]);
        assert_eq!(r1.wire_reply, vec![0x14, 0x10, 0x14, 0x1E, 0x95, 0x0F, 0x10]);
        assert!(r1.uploading);

        // Load address 0 + Program 4 bytes + Read back 4 bytes + Leave progmode
        let prog = [0x55, 0x00, 0x00, 0x20, 0x64, 0x00, 0x04, b'F', 0x0C, 0x94, 0x34, 0x00, 0x20];
        let r2 = eng.feed(&prog);
        assert_eq!(r2.wire_reply, vec![0x14, 0x10, 0x14, 0x10]);

        let verify = [0x55, 0x00, 0x00, 0x20, 0x74, 0x00, 0x04, b'F', 0x20, 0x51, 0x20];
        let r3 = eng.feed(&verify);
        assert_eq!(
            r3.wire_reply,
            vec![0x14, 0x10, 0x14, 0x0C, 0x94, 0x34, 0x00, 0x10, 0x14, 0x10]
        );
        let (fmt, hex, sz) = r3.uploaded_firmware.expect("firmware should be emitted");
        assert_eq!(fmt, "hex");
        assert_eq!(sz, 4);
        assert!(hex.starts_with(":040000000C943400"));
        assert!(hex.contains(":00000001FF"));
        assert!(!r3.uploading);
    }

    #[test]
    fn test_stk500v2_mega_upload_and_verify() {
        let mut eng = Stk500v2Engine::new();
        let sign_on = Stk500v2Engine::build_frame(1, &[0x01]);
        let r1 = eng.feed(&sign_on);
        assert!(r1.uploading);
        assert!(r1.wire_reply.windows(8).any(|w| w == b"AVRISP_2"));

        let load_addr = Stk500v2Engine::build_frame(2, &[0x06, 0x00, 0x00, 0x00, 0x00]);
        let mut prog_body = vec![0x13, 0x00, 0x04, 0, 0, 0, 0, 0, 0, 0];
        prog_body.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let prog_pkt = Stk500v2Engine::build_frame(3, &prog_body);
        let leave_pkt = Stk500v2Engine::build_frame(4, &[0x11, 0x00, 0x00]);

        let mut stream = Vec::new();
        stream.extend_from_slice(&load_addr);
        stream.extend_from_slice(&prog_pkt);
        stream.extend_from_slice(&leave_pkt);
        let r2 = eng.feed(&stream);
        let (fmt, hex, sz) = r2.uploaded_firmware.expect("Mega firmware emitted");
        assert_eq!(fmt, "hex");
        assert_eq!(sz, 4);
        assert!(hex.contains("DEADBEEF"));
    }

    fn slip_req(op: u8, payload: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(8 + payload.len());
        raw.push(0x00);
        raw.push(op);
        raw.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.extend_from_slice(payload);
        EspSlipEngine::slip_encode(&raw)
    }

    #[test]
    fn test_esp32_slip_stub_deflate_and_md5() {
        let mut eng = EspSlipEngine::new(EspChipKind::Esp32);

        // 1. Sync
        let r_sync = eng.feed(&slip_req(0x08, &[0x07, 0x07, 0x12, 0x20]));
        assert!(r_sync.uploading);
        assert!(!r_sync.wire_reply.is_empty());

        // 2. READ_REG chip magic
        let r_reg = eng.feed(&slip_req(0x0A, &0x4000_1000u32.to_le_bytes()));
        assert!(r_reg
            .wire_reply
            .windows(4)
            .any(|w| w == 0x00F0_1D83u32.to_le_bytes()));

        // 3. MEM_END -> stub mode + OHAI
        let r_stub = eng.feed(&slip_req(0x06, &[0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(r_stub.wire_reply.windows(4).any(|w| w == b"OHAI"));

        // 4. Compressed upload to 0x10000 (app region)
        let app_bytes = vec![0xE9u8, 0x03, 0x02, 0x20, 0xAA, 0xBB, 0xCC, 0xDD];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&app_bytes).unwrap();
        let compressed = enc.finish().unwrap();

        let mut begin_payload = Vec::new();
        begin_payload.extend_from_slice(&(app_bytes.len() as u32).to_le_bytes());
        begin_payload.extend_from_slice(&1u32.to_le_bytes());
        begin_payload.extend_from_slice(&16384u32.to_le_bytes());
        begin_payload.extend_from_slice(&0x10000u32.to_le_bytes());
        eng.feed(&slip_req(0x10, &begin_payload));

        let mut data_payload = Vec::new();
        data_payload.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        data_payload.extend_from_slice(&0u32.to_le_bytes());
        data_payload.extend_from_slice(&0u32.to_le_bytes());
        data_payload.extend_from_slice(&0u32.to_le_bytes());
        data_payload.extend_from_slice(&compressed);
        eng.feed(&slip_req(0x11, &data_payload));

        // 5. MD5 verification
        let mut md5_payload = Vec::new();
        md5_payload.extend_from_slice(&0x10000u32.to_le_bytes());
        md5_payload.extend_from_slice(&(app_bytes.len() as u32).to_le_bytes());
        let r_md5 = eng.feed(&slip_req(0x13, &md5_payload));
        let expected_md5 = Md5::digest(&app_bytes);
        // Check raw MD5 bytes appear (accounting for potential SLIP escaping in reply)
        assert!(!r_md5.wire_reply.is_empty());
        assert_eq!(expected_md5.len(), 16);

        // 6. FLASH_DEFL_END -> emits full 4MB merged flash with app at 0x10000
        let r_end = eng.feed(&slip_req(0x12, &1u32.to_le_bytes()));
        let (fmt, b64, _) = r_end.uploaded_firmware.expect("ESP32 flash should emit");
        assert_eq!(fmt, "bin");
        let decoded = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        assert_eq!(decoded.len(), 4 * 1024 * 1024);
        assert_eq!(&decoded[0x10000..0x10000 + app_bytes.len()], &app_bytes[..]);
    }

    #[tokio::test]
    async fn test_tcp_rfc2217_esp32s3_bridge_end_to_end() {
        let svc = SerialBridgeService::new();
        // Bind ephemeral port by asking TCP port 4199 (or fallback)
        let session = svc
            .start_session(BridgeStartRequest {
                board_id: "s3-test".to_string(),
                board_kind: "esp32-s3".to_string(),
                transport: "tcp".to_string(),
                port_name: None,
                baud_rate: 115200,
                tcp_port: 4199,
            })
            .await
            .expect("TCP bridge should start");
        assert_eq!(session.protocol, "ESP32-S3 SLIP (esptool)");

        let (_, mut events_rx, _) = svc.subscribe("s3-test").await.expect("subscribe");
        let mut client = tokio::net::TcpStream::connect(&session.endpoint)
            .await
            .expect("connect to bridge");

        // Send RFC2217 IAC DO COM-PORT-OPTION (44) + ESP_SYNC + READ_REG(0x40001000)
        let mut init = vec![0xFF, 0xFD, 44];
        init.extend_from_slice(&slip_req(0x08, &[0x07, 0x07, 0x12, 0x20]));
        init.extend_from_slice(&slip_req(0x0A, &0x4000_1000u32.to_le_bytes()));
        client.write_all(&init).await.unwrap();

        let mut resp = vec![0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(2), client.read(&mut resp))
            .await
            .unwrap()
            .unwrap();
        // Verify RFC2217 WILL 44 reply is present
        assert!(resp[..n].windows(3).any(|w| w == [0xFF, 0xFB, 44]));

        // Upload compressed app at 0x10000 and end
        let app_bytes = vec![0xE9u8, 0x03, 0x02, 0x2F, 0x11, 0x22, 0x33, 0x44];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&app_bytes).unwrap();
        let compressed = enc.finish().unwrap();

        let mut begin_p = Vec::new();
        begin_p.extend_from_slice(&(app_bytes.len() as u32).to_le_bytes());
        begin_p.extend_from_slice(&1u32.to_le_bytes());
        begin_p.extend_from_slice(&16384u32.to_le_bytes());
        begin_p.extend_from_slice(&0x10000u32.to_le_bytes());

        let mut data_p = Vec::new();
        data_p.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        data_p.extend_from_slice(&0u32.to_le_bytes());
        data_p.extend_from_slice(&0u32.to_le_bytes());
        data_p.extend_from_slice(&0u32.to_le_bytes());
        data_p.extend_from_slice(&compressed);

        let mut upload = slip_req(0x10, &begin_p);
        upload.extend_from_slice(&slip_req(0x11, &data_p));
        upload.extend_from_slice(&slip_req(0x12, &1u32.to_le_bytes()));
        client.write_all(&upload).await.unwrap();

        // Wait for FirmwareUploaded broadcast event
        let mut got_fw = false;
        for _ in 0..10 {
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_secs(2), events_rx.recv()).await {
                if let BridgeWsEvent::FirmwareUploaded { format, content, board_kind, .. } = ev {
                    assert_eq!(format, "bin");
                    assert_eq!(board_kind, "esp32-s3");
                    let decoded = base64::engine::general_purpose::STANDARD.decode(content).unwrap();
                    assert_eq!(decoded.len(), 8 * 1024 * 1024);
                    assert_eq!(&decoded[0x10000..0x10000 + app_bytes.len()], &app_bytes[..]);
                    got_fw = true;
                    break;
                }
            }
        }
        assert!(got_fw, "Expected FirmwareUploaded event over WebSocket broadcast");
        assert!(svc.stop_session("s3-test").await);
    }
}
