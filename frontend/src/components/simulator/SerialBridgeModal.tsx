import { useEffect, useState, useCallback } from 'react';
import {
  attachBridgeClient,
  fetchBridgePorts,
  fetchBridgeSessions,
  getActiveBridgeClient,
  startBridgeSession,
  stopBridgeSession,
  subscribeBridgeState,
  type BridgePortsResponse,
  type BridgeSessionInfo,
  type BridgeUploadProgress,
} from '../../services/serialBridgeService';
import { boardDisplayName, type BoardInstance } from '../../types/board';
import './SerialBridgeModal.css';

interface SerialBridgeModalProps {
  isOpen: boolean;
  onClose: () => void;
  board: BoardInstance | undefined;
}

export function SerialBridgeModal({ isOpen, onClose, board }: SerialBridgeModalProps) {
  const [portsInfo, setPortsInfo] = useState<BridgePortsResponse | null>(null);
  const [loadingPorts, setLoadingPorts] = useState(false);
  const [transport, setTransport] = useState<'serial' | 'tcp' | 'pty'>('serial');
  const [selectedPort, setSelectedPort] = useState('');
  const [manualPort, setManualPort] = useState('');
  const [tcpPort, setTcpPort] = useState('4000');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [activeSession, setActiveSession] = useState<BridgeSessionInfo | null>(null);
  const [progress, setProgress] = useState<BridgeUploadProgress | null>(null);

  const boardId = board?.id ?? '';
  const boardKind = board?.boardKind ?? '';

  const refreshPorts = useCallback(async () => {
    setLoadingPorts(true);
    setError(null);
    try {
      const info = await fetchBridgePorts();
      setPortsInfo(info);
      if (info.supports_pty && info.ports.length === 0) {
        setTransport('pty');
      } else if (info.ports.length > 0 && !selectedPort) {
        setSelectedPort(info.ports[0].name);
      }
      // Re-sync existing server session if page was refreshed
      if (boardId) {
        const local = getActiveBridgeClient(boardId);
        if (local) {
          setActiveSession(local.session);
          setProgress(local.progress);
        } else {
          const sessions = await fetchBridgeSessions();
          const match = sessions.find((s) => s.board_id === boardId && s.state !== 'stopped');
          if (match) {
            attachBridgeClient(boardId, match);
            setActiveSession(match);
          }
        }
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingPorts(false);
    }
  }, [boardId, selectedPort]);

  useEffect(() => {
    if (!isOpen) return;
    void refreshPorts();
  }, [isOpen, refreshPorts]);

  useEffect(() => {
    if (!boardId) return;
    const sync = () => {
      const st = getActiveBridgeClient(boardId);
      setActiveSession(st?.session ?? null);
      setProgress(st?.progress ?? null);
    };
    sync();
    return subscribeBridgeState(sync);
  }, [boardId]);

  if (!isOpen || !board) return null;

  const isEsp32 = boardKind.startsWith('esp32');
  const isMega = boardKind === 'arduino-mega';
  const effectivePort = (manualPort.trim() || selectedPort.trim());

  const handleStart = async () => {
    setBusy(true);
    setError(null);
    try {
      const res = await startBridgeSession({
        board_id: board.id,
        board_kind: board.boardKind,
        transport,
        port_name: transport === 'serial' ? effectivePort : undefined,
        baud_rate: 115200,
        tcp_port: Number(tcpPort) || 4000,
      });
      if (!res.ok) {
        setError(res.error);
        return;
      }
      attachBridgeClient(board.id, res.session);
      setActiveSession(res.session);
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    setError(null);
    try {
      await stopBridgeSession(board.id);
      setActiveSession(null);
      setProgress(null);
    } finally {
      setBusy(false);
    }
  };

  const tcpCliExample = isEsp32
    ? `esptool --port rfc2217://127.0.0.1:${tcpPort || '4000'} --baud 115200 write_flash 0x10000 firmware.bin`
    : isMega
      ? `avrdude -c wiring -p atmega2560 -P net:127.0.0.1:${tcpPort || '4000'} -D -U flash:w:sketch.hex:i`
      : `avrdude -c arduino -p atmega328p -P net:127.0.0.1:${tcpPort || '4000'} -D -U flash:w:sketch.hex:i`;

  const stateLabel =
    activeSession?.state === 'uploading'
      ? 'Recibiendo firmware desde IDE...'
      : activeSession?.state === 'passthrough'
        ? 'Conectado (Monitor Serie activo)'
        : activeSession?.state === 'error'
          ? 'Error de puerto'
          : 'Escuchando conexión externa';

  const progressPct =
    progress && progress.total > 0 ? Math.min(100, Math.round((progress.bytes / progress.total) * 100)) : 0;

  return (
    <div className="sb-overlay" onClick={onClose}>
      <div className="sb-modal" onClick={(e) => e.stopPropagation()}>
        <div className="sb-header">
          <div className="sb-title-wrap">
            <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="#22d3ee" strokeWidth="2">
              <path d="M12 2v12" />
              <path d="M8 6l4-4 4 4" />
              <circle cx="12" cy="18" r="3" />
              <path d="M5 10v3a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-3" />
            </svg>
            <h3 className="sb-title">Modo Puente USB — Arduino IDE</h3>
            <span className="sb-badge">{boardDisplayName(board)}</span>
          </div>
          <button className="sb-close" onClick={onClose} title="Cerrar">
            &times;
          </button>
        </div>

        <div className="sb-body">
          <p className="sb-desc">
            Conecta <strong>Arduino IDE</strong> (o PlatformIO) directamente a esta placa simulada como si
            estuviera conectada a tu USB: al pulsar <strong>Subir</strong> en Arduino IDE el firmware se
            carga automáticamente en el circuito y el <strong>Monitor Serie</strong> funciona en ambos sentidos.
          </p>

          {activeSession && (
            <div className="sb-status-card">
              <div className="sb-status-top">
                <span className="sb-pill-live">
                  <span className="sb-dot" />
                  {stateLabel}
                </span>
                <span className="sb-badge">{activeSession.protocol}</span>
              </div>
              <div className="sb-metrics">
                <span>Endpoint: {activeSession.endpoint}</span>
                <span>Uploads: {activeSession.upload_count}</span>
                <span>RX: {activeSession.rx_bytes} B</span>
                <span>TX: {activeSession.tx_bytes} B</span>
              </div>
              {activeSession.state === 'uploading' && progress && (
                <div>
                  <div className="sb-progress-track">
                    <div className="sb-progress-fill" style={{ width: `${Math.max(8, progressPct)}%` }} />
                  </div>
                </div>
              )}
              {activeSession.last_error && (
                <div className="sb-error-box">{activeSession.last_error}</div>
              )}
            </div>
          )}

          <div className="sb-tabs">
            <button
              className={`sb-tab ${transport === 'serial' ? 'active' : ''}`}
              onClick={() => setTransport('serial')}
              disabled={!!activeSession}
            >
              Puerto COM Virtual (Arduino IDE)
            </button>
            {portsInfo?.supports_pty && (
              <button
                className={`sb-tab ${transport === 'pty' ? 'active' : ''}`}
                onClick={() => setTransport('pty')}
                disabled={!!activeSession}
              >
                PTY Linux Automático
              </button>
            )}
            <button
              className={`sb-tab ${transport === 'tcp' ? 'active' : ''}`}
              onClick={() => setTransport('tcp')}
              disabled={!!activeSession}
            >
              Puente TCP / RFC2217 (Sin driver)
            </button>
          </div>

          {transport === 'serial' && (
            <>
              <div className="sb-field">
                <label>Puerto COM del lado de MCU Maker (el otro extremo del par lo eliges en Arduino IDE)</label>
                <div className="sb-row">
                  <select
                    className="sb-select"
                    value={selectedPort}
                    onChange={(e) => setSelectedPort(e.target.value)}
                    disabled={!!activeSession || loadingPorts}
                  >
                    {portsInfo?.ports.length ? (
                      portsInfo.ports.map((p) => (
                        <option key={p.name} value={p.name}>
                          {p.name} — {p.description} {p.is_virtual ? '(Virtual)' : ''}
                        </option>
                      ))
                    ) : (
                      <option value="">No se detectaron puertos COM</option>
                    )}
                  </select>
                  <button className="sb-btn" onClick={() => void refreshPorts()} disabled={loadingPorts}>
                    {loadingPorts ? 'Buscando...' : 'Actualizar'}
                  </button>
                </div>
              </div>

              <div className="sb-field">
                <label>O escribe el puerto manualmente (ej. COM11, CNCB0 o /dev/pts/3)</label>
                <input
                  className="sb-input"
                  placeholder="Opcional: ej. COM11 o CNCB0"
                  value={manualPort}
                  onChange={(e) => setManualPort(e.target.value)}
                  disabled={!!activeSession}
                />
              </div>

              {portsInfo?.platform === 'windows' && portsInfo.ports.length === 0 && (
                <div className={portsInfo.hvci_enabled ? 'sb-warn-box' : 'sb-info-box'}>
                  <strong>Cómo crear el par de puertos COM virtuales en Windows:</strong>
                  <br />
                  {portsInfo.hvci_enabled ? (
                    <>
                      Tu Windows 11 tiene <strong>Integridad de memoria (HVCI)</strong> activada. Instala{' '}
                      <strong>HHD Free Virtual Serial Ports</strong> (driver WHQL firmado compatible con
                      Windows 11) y crea un par puente (ej. <code>COM10 ↔ COM11</code>). Luego selecciona{' '}
                      <code>COM11</code> aquí y <code>COM10</code> en <strong>Arduino IDE → Herramientas → Puerto</strong>.
                    </>
                  ) : (
                    <>
                      Instala <strong>com0com</strong> o <strong>HHD Free Virtual Serial Ports</strong> para
                      crear un par virtual (ej. <code>COM10 ↔ COM11</code>). Selecciona <code>COM11</code> aquí
                      y <code>COM10</code> en <strong>Arduino IDE → Herramientas → Puerto</strong>.
                    </>
                  )}
                </div>
              )}
            </>
          )}

          {transport === 'pty' && (
            <div className="sb-info-box">
              <strong>Modo PTY nativo de Linux (0 drivers):</strong> Al activar el puente, MCU Maker creará
              automáticamente un dispositivo <code>/dev/pts/N</code> listo para abrirse desde Arduino IDE o
              Monitor Serie.
            </div>
          )}

          {transport === 'tcp' && (
            <>
              <div className="sb-field">
                <label>Puerto TCP local (127.0.0.1)</label>
                <input
                  className="sb-input"
                  type="number"
                  min={1024}
                  max={65535}
                  value={tcpPort}
                  onChange={(e) => setTcpPort(e.target.value)}
                  disabled={!!activeSession}
                />
              </div>
              <div className="sb-info-box">
                <strong>Modo sin drivers (compatible con Windows 11 HVCI):</strong> Permite subir firmware y
                abrir consola serial directamente por red local desde <code>avrdude</code>,{' '}
                <code>esptool</code> o <strong>PlatformIO</strong>:
                <code className="sb-code">{tcpCliExample}</code>
              </div>
            </>
          )}

          {error && <div className="sb-error-box">{error}</div>}
        </div>

        <div className="sb-footer">
          <button className="sb-btn" onClick={onClose}>
            Cerrar
          </button>
          {activeSession ? (
            <button className="sb-btn sb-btn-danger" onClick={() => void handleStop()} disabled={busy}>
              {busy ? 'Deteniendo...' : 'Detener Puente'}
            </button>
          ) : (
            <button
              className="sb-btn sb-btn-primary"
              onClick={() => void handleStart()}
              disabled={busy || (transport === 'serial' && !effectivePort)}
            >
              {busy ? 'Activando...' : 'Activar Modo Puente'}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
