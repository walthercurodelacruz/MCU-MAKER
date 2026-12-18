/**
 * serialBridgeService — Connects MCU Maker's Rust Serial Bridge (Virtual COM /
 * Linux PTY / TCP-RFC2217) to a simulated board on the canvas so external IDEs
 * like Arduino IDE can upload firmware (STK500v1, STK500v2, ESP32 SLIP) and
 * communicate bidirectionally over Serial Monitor as if plugged into USB.
 */
import { getApiBase } from '../lib/apiBase';
import { addSerialTapListener } from '../store/serialTap';
import { appendSimulatorNote, useSimulatorStore } from '../store/useSimulatorStore';
import type { BoardKind } from '../types/board';

export const BRIDGE_SUPPORTED_BOARDS = new Set<string>([
  'arduino-uno',
  'arduino-nano',
  'arduino-mega',
  'esp32',
  'esp32-s3',
  'esp32-c3',
]);

export function isBridgeSupportedBoard(kind: BoardKind | string | undefined): boolean {
  return !!kind && BRIDGE_SUPPORTED_BOARDS.has(kind);
}

export interface DetectedPort {
  name: string;
  description: string;
  is_virtual: boolean;
  port_type: string;
}

export interface BridgePortsResponse {
  platform: string;
  hvci_enabled: boolean;
  supports_pty: boolean;
  ports: DetectedPort[];
}

export interface BridgeSessionInfo {
  board_id: string;
  board_kind: string;
  protocol: string;
  transport: string;
  endpoint: string;
  state: 'listening' | 'uploading' | 'passthrough' | 'error' | 'stopped' | string;
  rx_bytes: number;
  tx_bytes: number;
  upload_count: number;
  last_upload_bytes: number;
  last_error: string | null;
}

export interface BridgeUploadProgress {
  phase: string;
  bytes: number;
  total: number;
}

export interface BridgeStartParams {
  board_id: string;
  board_kind: string;
  transport: 'ide' | 'serial' | 'tcp' | 'pty';
  port_name?: string;
  baud_rate?: number;
  tcp_port?: number;
}

export function wsUrlForBoard(boardId: string): string {
  const base = getApiBase();
  const encoded = encodeURIComponent(boardId);
  if (/^https?:\/\//i.test(base)) {
    const wsBase = base.replace(/^http/i, 'ws');
    return `${wsBase}/serial-bridge/ws/${encoded}`;
  }
  const proto =
    typeof window !== 'undefined' && window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const host = typeof window !== 'undefined' ? window.location.host : 'localhost:8001';
  const prefix = base.startsWith('/') ? base : `/${base}`;
  return `${proto}//${host}${prefix}/serial-bridge/ws/${encoded}`;
}

export async function fetchBridgePorts(): Promise<BridgePortsResponse> {
  const res = await fetch(`${getApiBase()}/serial-bridge/ports`);
  if (!res.ok) {
    throw new Error(`No se pudieron listar los puertos seriales (HTTP ${res.status})`);
  }
  return res.json();
}

export async function fetchBridgeSessions(): Promise<BridgeSessionInfo[]> {
  const res = await fetch(`${getApiBase()}/serial-bridge/status`);
  if (!res.ok) return [];
  const data = await res.json();
  return Array.isArray(data.sessions) ? data.sessions : [];
}

export async function startBridgeSession(
  params: BridgeStartParams,
): Promise<{ ok: true; session: BridgeSessionInfo } | { ok: false; error: string }> {
  const res = await fetch(`${getApiBase()}/serial-bridge/start`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(params),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok || !data.success) {
    return {
      ok: false,
      error: data.error || data.detail || `Error iniciando Modo Puente (HTTP ${res.status})`,
    };
  }
  return { ok: true, session: data.session as BridgeSessionInfo };
}

export interface IdePluginStatus {
  success: boolean;
  installed?: boolean;
  ide_detected?: boolean;
  platforms?: string[];
  note?: string;
  error?: string;
}

export async function fetchIdePluginStatus(): Promise<IdePluginStatus> {
  try {
    const res = await fetch(`${getApiBase()}/serial-bridge/ide-plugin/status`);
    return (await res.json()) as IdePluginStatus;
  } catch {
    return { success: false, error: 'No se pudo consultar el estado de la integración' };
  }
}

export async function installIdePlugin(): Promise<IdePluginStatus> {
  try {
    const res = await fetch(`${getApiBase()}/serial-bridge/ide-plugin/install`, { method: 'POST' });
    return (await res.json()) as IdePluginStatus;
  } catch {
    return { success: false, error: 'No se pudo instalar la integración con Arduino IDE' };
  }
}

export async function stopBridgeSession(boardId: string): Promise<void> {
  disconnectBridgeClient(boardId);
  await fetch(`${getApiBase()}/serial-bridge/stop`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ board_id: boardId }),
  }).catch(() => {});
}

// ── Active Client WebSocket Connections (survive modal close!) ───────────────

interface ActiveBridgeClient {
  ws: WebSocket;
  unsubTap: () => void;
  session: BridgeSessionInfo;
  progress: BridgeUploadProgress | null;
}

const activeClients = new Map<string, ActiveBridgeClient>();
const stateListeners = new Set<() => void>();

function notifyListeners(): void {
  for (const fn of stateListeners) {
    try {
      fn();
    } catch {
      /* ignore */
    }
  }
}

export function subscribeBridgeState(fn: () => void): () => void {
  stateListeners.add(fn);
  return () => {
    stateListeners.delete(fn);
  };
}

export function getActiveBridgeClient(
  boardId: string,
): { session: BridgeSessionInfo; progress: BridgeUploadProgress | null } | null {
  const entry = activeClients.get(boardId);
  if (!entry) return null;
  return { session: entry.session, progress: entry.progress };
}

export function disconnectBridgeClient(boardId: string): void {
  const existing = activeClients.get(boardId);
  if (!existing) return;
  existing.unsubTap();
  try {
    existing.ws.close();
  } catch {
    /* ignore */
  }
  activeClients.delete(boardId);
  notifyListeners();
}

export function attachBridgeClient(boardId: string, initialSession: BridgeSessionInfo): void {
  disconnectBridgeClient(boardId);

  const ws = new WebSocket(wsUrlForBoard(boardId));

  // Forward simulated board's UART TX bytes -> Rust serial bridge -> Arduino IDE Serial Monitor
  const unsubTap = addSerialTapListener((tapBoardId, chunk) => {
    if (tapBoardId !== boardId) return;
    if (ws.readyState === WebSocket.OPEN && chunk.length > 0) {
      ws.send(JSON.stringify({ type: 'serial_tx', data: { text: chunk } }));
    }
  });

  const entry: ActiveBridgeClient = {
    ws,
    unsubTap,
    session: initialSession,
    progress: null,
  };
  activeClients.set(boardId, entry);
  notifyListeners();

  ws.onmessage = (ev) => {
    try {
      const msg = JSON.parse(String(ev.data));
      if (msg.type === 'status' && msg.data) {
        entry.session = msg.data as BridgeSessionInfo;
        if (entry.session.state !== 'uploading') {
          entry.progress = null;
        }
        notifyListeners();
      } else if (msg.type === 'upload_progress' && msg.data) {
        entry.progress = msg.data as BridgeUploadProgress;
        notifyListeners();
      } else if (msg.type === 'serial_rx' && msg.data?.text) {
        // Incoming bytes from Arduino IDE Serial Monitor -> simulated board UART RX
        useSimulatorStore.getState().serialWriteToBoard(boardId, String(msg.data.text));
      } else if (msg.type === 'firmware_uploaded' && msg.data?.content) {
        entry.progress = null;
        const sizeKb = ((Number(msg.data.byte_size) || 0) / 1024).toFixed(1);
        appendSimulatorNote(
          boardId,
          `Modo Puente: firmware recibido desde IDE externo (${sizeKb} KB). Reiniciando placa...`,
        );

        // Hot-reload firmware directly into the active board and start simulation
        const sim = useSimulatorStore.getState();
        const targetBoard = sim.boards.find((b) => b.id === boardId);
        if (targetBoard) {
          if (targetBoard.running) {
            sim.stopBoard(boardId);
          }
          sim.compileBoardProgram(boardId, String(msg.data.content));
          setTimeout(() => {
            useSimulatorStore.getState().startBoard(boardId);
          }, 120);
        }
        notifyListeners();
      }
    } catch (err) {
      console.warn('[serialBridgeService] Failed to parse WS event:', err);
    }
  };

  ws.onclose = () => {
    if (activeClients.get(boardId) === entry) {
      entry.unsubTap();
      activeClients.delete(boardId);
      notifyListeners();
    }
  };
}
