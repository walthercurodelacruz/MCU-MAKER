/**
 * A note the simulator writes about a run ("[MCU Maker] ...") has to be
 * readable where the user is looking.
 */
import { describe, it, expect } from 'vitest';

describe('appendSimulatorNote', () => {
  it('lands in the serial monitor of a simulated MCU board', async () => {
    const { useSimulatorStore, appendSimulatorNote } = await import('../store/useSimulatorStore');
    const id = useSimulatorStore.getState().addBoard('arduino-uno', 10, 10);

    appendSimulatorNote(id, 'a note for an MCU board');

    await new Promise((r) => setTimeout(r, 50));
    const board = useSimulatorStore.getState().boards.find((b) => b.id === id);
    expect(board?.serialOutput).toContain('[MCU Maker] a note for an MCU board');
  });
});
