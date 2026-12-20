// @vitest-environment jsdom
/**
 * Board buses F0: pin function tables for the OSS boards (DESIGN section 5.2).
 *
 * The board kinds come from BOARD_KIND_LABELS, which the compiler keeps
 * exhaustive over the BoardKind union, and the tables are looked up through
 * the registry the fabric will use, so a board added without a table fails
 * here rather than silently falling back to another board's pinout (what
 * boardProtocols.ts does today).
 *
 * The pads side mounts the real board elements (the same pinInfo the canvas
 * wires to) and resolves every pad through boardPinToNumber: a table pin no
 * pad reaches is either a typo or a pad the mapping loses, and both are
 * pinned down by name below. The known-answer rows are read off the
 * datasheets and core variant files each table cites.
 */
import { describe, it, expect } from 'vitest';
import '@wokwi/elements';
import '../../components/mcu-maker-components/Esp32Element';
import '../../components/mcu-maker-components/PiPicoWElement';
import '../../components/mcu-maker-components/Attiny85Element';
import { BOARD_KIND_LABELS, type BoardKind } from '../../types/board';
import { boardPinToNumber } from '../../utils/boardPinMapping';
import '../../simulation/buses/boardPinTables';
import {
  controllerOf,
  functionsOfPin,
  getBoardPinFunctions,
  type BusKind,
  type BusSignal,
  type PinFunction,
} from '../../simulation/buses/pinFunctions';

const OSS_KINDS = Object.keys(BOARD_KIND_LABELS) as BoardKind[];

function missingTables(kinds: readonly string[]): string[] {
  return kinds.filter((k) => getBoardPinFunctions(k) === undefined);
}

// ── Pads: what a wire on the canvas can reach ────────────────────────────────

/** The tag BoardOnCanvas renders for a kind. */
function padNames(kind: BoardKind): string[] {
  let tag: string;
  if (kind === 'arduino-uno' || kind === 'arduino-nano' || kind === 'arduino-mega')
    tag = `wokwi-${kind}`;
  else if (kind === 'raspberry-pi-pico' || kind === 'pi-pico-w') tag = 'mcu-maker-pi-pico-w';
  else if (kind === 'attiny85') tag = 'mcu-maker-attiny85';
  else tag = 'mcu-maker-esp32';
  const el = document.createElement(tag);
  if (tag === 'mcu-maker-esp32') el.setAttribute('board-kind', kind);
  return (el as unknown as { pinInfo: Array<{ name: string }> }).pinInfo.map((p) => p.name);
}

function reachablePins(kind: BoardKind): Set<number> {
  const out = new Set<number>();
  for (const name of padNames(kind)) {
    const n = boardPinToNumber(kind, name);
    if (n !== null && n >= 0) out.add(n);
  }
  return out;
}

function defaultPinsOf(
  kind: BoardKind,
): Array<{ bus: BusKind; unit: number; signal: BusSignal; pin: number }> {
  const out: Array<{ bus: BusKind; unit: number; signal: BusSignal; pin: number }> = [];
  for (const c of getBoardPinFunctions(kind)!.controllers) {
    for (const [signal, value] of Object.entries(c.defaultPins) as Array<
      [BusSignal, number | number[]]
    >) {
      for (const pin of Array.isArray(value) ? value : [value])
        out.push({ bus: c.bus, unit: c.unit, signal, pin });
    }
  }
  return out;
}

const SIGNALS_OF: Record<BusKind, BusSignal[]> = {
  spi: ['sck', 'mosi', 'miso', 'cs'],
  i2c: ['sda', 'scl'],
  uart: ['tx', 'rx', 'rts', 'cts'],
};

const sorted = (xs: Iterable<number>) => Array.from(new Set(xs)).sort((a, b) => a - b);

/**
 * Core default pins the board does not break out. Real hardware facts: the
 * core picks the pin, the board has no pad for it, so begin() without pins
 * lands on a line no wire can touch.
 */
const DEFAULTS_OFF_HEADER: Partial<Record<string, number[]>> = {};

const PAD_MAP_GAPS: Partial<Record<string, number[]>> = {};

// ── Coverage ─────────────────────────────────────────────────────────────────

describe('pin function tables: coverage of the OSS board kinds', () => {
  it('enumerates the 9 supported OSS board kinds', () => {
    expect(OSS_KINDS.length).toBe(9);
    expect(OSS_KINDS).toContain('arduino-uno');
    expect(OSS_KINDS).toContain('raspberry-pi-pico');
    expect(OSS_KINDS).toContain('esp32-s3');
  });

  it('the coverage check reports a kind without a table (negative control)', () => {
    expect(missingTables(['arduino-uno', 'board-with-no-table'])).toEqual(['board-with-no-table']);
  });

  it('every OSS board kind has a pin function table', () => {
    expect(missingTables(OSS_KINDS)).toEqual([]);
  });
});

// ── Shape ────────────────────────────────────────────────────────────────────

describe.each(OSS_KINDS)('pin function table of %s', (kind) => {
  const table = () => getBoardPinFunctions(kind)!;

  it('names its source and its controllers once each', () => {
    const t = table();
    expect(['fixed', 'mux', 'matrix']).toContain(t.routing);
    expect(t.source.length).toBeGreaterThan(20);
    expect(t.controllers.length).toBeGreaterThan(0);
    const ids = t.controllers.map((c) => `${c.bus}/${c.unit}`);
    expect(new Set(ids).size).toBe(ids.length);
    for (const c of t.controllers) expect(c.name.length).toBeGreaterThan(0);
  });

  it('only lists functions of declared controllers, each once, with a CS index on CS only', () => {
    const t = table();
    for (const [key, fns] of Object.entries(t.pins)) {
      const pin = Number(key);
      expect(Number.isInteger(pin) && pin >= 0, `pin key ${key}`).toBe(true);
      expect(fns.length, `pin ${pin}`).toBeGreaterThan(0);
      const seen = new Set<string>();
      for (const f of fns) {
        expect(controllerOf(kind, f.bus, f.unit), `pin ${pin}: ${f.bus}/${f.unit}`).toBeDefined();
        expect(f.signal === 'cs', `pin ${pin}: csIndex on ${f.signal}`).toBe(
          f.csIndex !== undefined,
        );
        const id = `${f.bus}/${f.unit}/${f.signal}/${f.csIndex ?? ''}`;
        expect(seen.has(id), `pin ${pin}: duplicate ${id}`).toBe(false);
        seen.add(id);
        expect(SIGNALS_OF[f.bus], `pin ${pin}`).toContain(f.signal);
      }
    }
  });

  it('carries every default data pin of the core on that pin', () => {
    const t = table();
    for (const d of defaultPinsOf(kind)) {
      // On fixed and mux silicon a chip select is a plain GPIO the core names
      // (PB12 on the Discovery, PB3 on the ATtiny85), not an alternate.
      if (d.signal === 'cs' && t.routing !== 'matrix') continue;
      if (t.routing === 'matrix' && !(d.pin in t.pins)) continue; // off the header, checked below
      const has = functionsOfPin(kind, d.pin).some(
        (f: PinFunction) => f.bus === d.bus && f.unit === d.unit && f.signal === d.signal,
      );
      expect(has, `${d.bus}/${d.unit} ${d.signal} default on pin ${d.pin}`).toBe(true);
    }
  });
});

// ── Pads ─────────────────────────────────────────────────────────────────────

describe.each(OSS_KINDS)('pin function table of %s against the board pads', (kind) => {
  it('every core default pin is a pad on the board, or is known not to be', () => {
    const reach = reachablePins(kind);
    const unreachable = defaultPinsOf(kind)
      .map((d) => d.pin)
      .filter((p) => !reach.has(p));
    expect(sorted(unreachable)).toEqual(sorted(DEFAULTS_OFF_HEADER[kind] ?? []));
  });

  it('every pin the table lists is a pad on the board, or a known pad-map gap', () => {
    const reach = reachablePins(kind);
    const listed = Object.keys(getBoardPinFunctions(kind)!.pins).map(Number);
    const unreachable = listed.filter((p) => !reach.has(p));
    expect(sorted(unreachable)).toEqual(sorted(PAD_MAP_GAPS[kind] ?? []));
  });
});

// ── Known answers ────────────────────────────────────────────────────────────

type Expect = [string, number, BusKind, number, BusSignal];

/** One row per datasheet / variant line checked by hand. */
const KNOWN: Expect[] = [
  // ATmega328P / ATmega2560 port alternates.
  ['arduino-uno', 0, 'uart', 0, 'rx'],
  ['arduino-uno', 11, 'spi', 0, 'mosi'],
  ['arduino-nano', 19, 'i2c', 0, 'scl'],
  ['arduino-mega', 18, 'uart', 1, 'tx'],
  ['arduino-mega', 17, 'uart', 2, 'rx'],
  ['arduino-mega', 14, 'uart', 3, 'tx'],
  ['arduino-mega', 20, 'i2c', 0, 'sda'],
  ['arduino-mega', 50, 'spi', 0, 'miso'],
  // ATtiny85 USI, master-mode naming (DO = MOSI on PB1).
  ['attiny85', 1, 'spi', 0, 'mosi'],
  ['attiny85', 0, 'spi', 0, 'miso'],
  ['attiny85', 0, 'i2c', 0, 'sda'],
  ['attiny85', 2, 'i2c', 0, 'scl'],
  // RP2040 GPIO function table, F1/F2/F3.
  ['raspberry-pi-pico', 0, 'uart', 0, 'tx'],
  ['raspberry-pi-pico', 0, 'spi', 0, 'miso'],
  ['raspberry-pi-pico', 0, 'i2c', 0, 'sda'],
  ['raspberry-pi-pico', 4, 'uart', 1, 'tx'],
  ['raspberry-pi-pico', 13, 'spi', 1, 'cs'],
  ['raspberry-pi-pico', 19, 'spi', 0, 'mosi'],
  ['pi-pico-w', 26, 'i2c', 1, 'sda'],
  ['pi-pico-w', 26, 'spi', 1, 'sck'],
  ['pi-pico-w', 26, 'uart', 1, 'cts'],
  ['pi-pico-w', 28, 'uart', 0, 'tx'],
  // ESP32 IO_MUX and arduino-esp32 3.3.10 defaults.
  ['esp32', 23, 'spi', 3, 'mosi'],
  ['esp32', 14, 'spi', 2, 'sck'],
  ['esp32', 17, 'uart', 2, 'tx'],
  ['esp32', 25, 'uart', 2, 'tx'],
  ['esp32', 22, 'i2c', 0, 'scl'],
  ['esp32-s3', 11, 'spi', 2, 'mosi'],
  ['esp32-s3', 16, 'uart', 0, 'cts'],
  ['esp32-s3', 16, 'uart', 1, 'tx'],
  ['esp32-s3', 8, 'i2c', 0, 'sda'],
  ['esp32-c3', 7, 'spi', 2, 'mosi'],
  ['esp32-c3', 6, 'spi', 2, 'sck'],
  ['esp32-c3', 6, 'spi', 2, 'mosi'],
];

describe('pin function tables: known answers from the datasheets', () => {
  it.each(KNOWN)('%s pin %i carries %s unit %i %s', (kind, pin, bus, unit, signal) => {
    expect(functionsOfPin(kind as BoardKind, pin)).toContainEqual(
      expect.objectContaining({ bus, unit, signal }),
    );
  });

  it('lists nothing for pins with no serial alternate', () => {
    expect(functionsOfPin('arduino-uno', 2)).toEqual([]);
    expect(functionsOfPin('esp32', 34)).toEqual([]); // input-only, no IO_MUX serial function
    expect(functionsOfPin('raspberry-pi-pico', 25)).toEqual([]); // on-board LED, not on the header
  });

  it('keeps slave-only and header-less controllers out', () => {
    expect(controllerOf('esp32-c3', 'i2c', 1)).toBeUndefined(); // the C3 has one I2C
    expect(controllerOf('arduino-uno', 'uart', 1)).toBeUndefined();
  });

  it('binds the Arduino objects the way each core does', () => {
    expect(controllerOf('esp32', 'spi', 3)?.arduino).toEqual(['SPI']); // VSPI
    expect(controllerOf('esp32-s3', 'spi', 2)?.arduino).toEqual(['SPI']); // FSPI
    expect(controllerOf('esp32', 'uart', 2)?.defaultPins).toEqual({ tx: 25, rx: 4 }); // 3.x, not 16/17
    expect(controllerOf('esp32-c3', 'uart', 0)?.arduino).toEqual(['Serial', 'Serial0']);
    expect(controllerOf('raspberry-pi-pico', 'spi', 1)?.arduino).toEqual(['SPI1']);
    expect(controllerOf('raspberry-pi-pico', 'i2c', 1)?.defaultPins).toEqual({ sda: 26, scl: 27 });
  });
});
