// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach } from 'vitest';
import axios from 'axios';
import { compileChip, chipCompileStatus } from '../services/chipCompileService';
import { compileRom } from '../services/romCompileService';
import { compileCode } from '../services/compilation';
import {
  fetchBridgePorts,
  fetchBridgeSessions,
  fetchIdePluginStatus,
  installIdePlugin,
  isBridgeSupportedBoard,
  startBridgeSession,
  stopBridgeSession,
  wsUrlForBoard,
} from '../services/serialBridgeService';

describe('API Contract Alignment with mcu-maker-server (Rust)', () => {
  afterEach(() => {
    delete window.__MCU_MAKER_API_BASE__;
    vi.restoreAllMocks();
  });

  it('compileChip posts to /api/compile-chip without trailing slash', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({
        success: true,
        wasm_base64: 'AA==',
        stdout: '',
        stderr: '',
        error: null,
        byte_size: 1,
      }),
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = await compileChip('void chip_setup(void) {}');
    expect(res.success).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      '/api/compile-chip',
      expect.objectContaining({ method: 'POST' }),
    );
  });

  it('chipCompileStatus requests /api/compile-chip/status', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({ available: false, wasi_sdk: null, sdk_include: null }),
    });
    vi.stubGlobal('fetch', fetchMock);

    const status = await chipCompileStatus();
    expect(status.available).toBe(false);
    expect(fetchMock).toHaveBeenCalledWith('/api/compile-chip/status', { credentials: 'include' });
  });

  it('compileRom posts to /api/compile-rom without trailing slash', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({
        success: true,
        rom_base64: 'q80=',
        byte_size: 2,
        stderr: '',
        error: null,
      }),
    });
    vi.stubGlobal('fetch', fetchMock);

    const res = await compileRom(':02000000ABCD86\n:00000001FF\n', '8080', 'hex');
    expect(res.success).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      '/api/compile-rom',
      expect.objectContaining({ method: 'POST' }),
    );
  });

  it('compileCode aborts promptly after consecutive poll failures instead of hanging forever', async () => {
    vi.spyOn(axios, 'post').mockResolvedValue({ data: { job_id: 'job-123' } });
    vi.spyOn(axios, 'get').mockRejectedValue(new Error('Network Error'));

    await expect(
      compileCode(
        [{ name: 'sketch.ino', content: 'void setup(){} void loop(){}' }],
        'arduino:avr:uno',
      ),
    ).rejects.toThrow(/Lost connection to the compile server/i);
  }, 20_000);

  it('isBridgeSupportedBoard matches the 6 serial-bridge canonical boards', () => {
    expect(isBridgeSupportedBoard('arduino-uno')).toBe(true);
    expect(isBridgeSupportedBoard('arduino-nano')).toBe(true);
    expect(isBridgeSupportedBoard('arduino-mega')).toBe(true);
    expect(isBridgeSupportedBoard('esp32')).toBe(true);
    expect(isBridgeSupportedBoard('esp32-s3')).toBe(true);
    expect(isBridgeSupportedBoard('esp32-c3')).toBe(true);
    expect(isBridgeSupportedBoard('attiny85')).toBe(false);
    expect(isBridgeSupportedBoard('raspberry-pi-pico')).toBe(false);
    expect(isBridgeSupportedBoard(undefined)).toBe(false);
  });

  it('serialBridgeService honors getApiBase() for HTTP routes and WebSocket URLs', async () => {
    // 1. Default relative /api base
    expect(wsUrlForBoard('uno-1')).toMatch(/^wss?:\/\/.+\/api\/serial-bridge\/ws\/uno-1$/);

    // 2. Custom window.__MCU_MAKER_API_BASE__ override (e.g. desktop wrapper / custom port)
    window.__MCU_MAKER_API_BASE__ = 'http://127.0.0.1:8005/api/';
    expect(wsUrlForBoard('esp32::main')).toBe(
      'ws://127.0.0.1:8005/api/serial-bridge/ws/esp32%3A%3Amain',
    );

    const fetchMock = vi.fn().mockImplementation(async (url: string) => {
      if (url.endsWith('/serial-bridge/ports')) {
        return {
          ok: true,
          json: async () => ({
            platform: 'windows',
            hvci_enabled: true,
            supports_pty: false,
            ports: [],
          }),
        };
      }
      if (url.endsWith('/serial-bridge/status')) {
        return { ok: true, json: async () => ({ sessions: [] }) };
      }
      if (url.endsWith('/serial-bridge/start')) {
        return {
          ok: true,
          json: async () => ({
            success: true,
            session: {
              board_id: 'uno-1',
              board_kind: 'arduino-uno',
              protocol: 'STK500v1',
              transport: 'ide',
              endpoint: '127.0.0.1:51000',
              state: 'listening',
              rx_bytes: 0,
              tx_bytes: 0,
              upload_count: 0,
              last_upload_bytes: 0,
              last_error: null,
            },
          }),
        };
      }
      if (
        url.endsWith('/serial-bridge/ide-plugin/status') ||
        url.endsWith('/serial-bridge/ide-plugin/install')
      ) {
        return { ok: true, json: async () => ({ success: true, installed: true }) };
      }
      return { ok: true, json: async () => ({ success: true, stopped: true }) };
    });
    vi.stubGlobal('fetch', fetchMock);

    const ports = await fetchBridgePorts();
    expect(ports.platform).toBe('windows');
    expect(fetchMock).toHaveBeenCalledWith('http://127.0.0.1:8005/api/serial-bridge/ports');

    const sessions = await fetchBridgeSessions();
    expect(sessions).toEqual([]);
    expect(fetchMock).toHaveBeenCalledWith('http://127.0.0.1:8005/api/serial-bridge/status');

    const started = await startBridgeSession({
      board_id: 'uno-1',
      board_kind: 'arduino-uno',
      transport: 'ide',
    });
    expect(started.ok).toBe(true);
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:8005/api/serial-bridge/start',
      expect.objectContaining({ method: 'POST' }),
    );

    const ideStatus = await fetchIdePluginStatus();
    expect(ideStatus.installed).toBe(true);
    const ideInstall = await installIdePlugin();
    expect(ideInstall.success).toBe(true);

    await stopBridgeSession('uno-1');
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:8005/api/serial-bridge/stop',
      expect.objectContaining({ method: 'POST' }),
    );
  });
});
