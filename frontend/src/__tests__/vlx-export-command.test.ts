// @vitest-environment jsdom
/**
 * Exporting a project as .vlx must be reachable, and what it produces must
 * be importable.
 *
 * Reported from mcumaker.dev: "It's not possible to export Project as .vlx".
 * It was true. The .vlx writer existed and was reachable from exactly two
 * places a web user never touches: the OSS save button (which the pro
 * overlay replaces with the server save modal at load time) and the desktop
 * app's native menu. The File menu's only project export produced a Wokwi
 * .zip. So the format could be imported (PROJECT_FILE_ACCEPT lists .vlx)
 * but never produced.
 */
import { describe, it, expect, beforeEach } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { useEditorStore } from '../store/useEditorStore';
import { useSimulatorStore } from '../store/useSimulatorStore';
import { buildVlxBlob, parseVlxFile } from '../utils/vlxFile';
import { PROJECT_FILE_ACCEPT } from '../utils/importProject';

const here = dirname(fileURLToPath(import.meta.url));
const read = (p: string) => readFileSync(resolve(here, '..', p), 'utf8');

beforeEach(() => {
  useSimulatorStore.setState({
    components: [],
    wires: [],
    boards: [
      {
        id: 'arduino-uno',
        boardKind: 'arduino-uno',
        x: 0,
        y: 0,
        activeFileGroupId: 'group-arduino-uno',
        languageMode: 'arduino',
      } as never,
    ],
    activeBoardId: 'arduino-uno',
  } as never);
  useEditorStore.getState().createFileGroup('group-arduino-uno', [
    { name: 'sketch.ino', content: 'void setup(){}\nvoid loop(){}\n' },
  ]);
});

describe('the .vlx export command', () => {
  it('is wired end to end: type, menu item, handler, registration', () => {
    expect(read('lib/editorCommands.ts')).toContain("'project.exportVlx'");

    const menu = read('components/editor/EditorMenuBar.tsx');
    expect(menu).toContain("id: 'project.exportVlx'");
    // Next to the .zip one, not hidden somewhere else in the menu.
    expect(menu.indexOf("'project.exportVlx'")).toBeLessThan(menu.indexOf("'project.export'"));

    const toolbar = read('components/editor/EditorToolbar.tsx');
    expect(toolbar).toContain('handleExportVlx');
    expect(toolbar).toContain("registerEditorCommand('project.exportVlx'");
    // Chip files sync on a debounce; the handler must flush before reading.
    const handler = toolbar.slice(toolbar.indexOf('const handleExportVlx'));
    expect(handler.slice(0, 600)).toContain('flushChipFileSync()');
  });

  it('is offered in every locale with the official .mcum extension', () => {
    for (const loc of ['en', 'es', 'pt-br', 'it', 'fr', 'zh-cn', 'de', 'ja', 'ru']) {
      const j = JSON.parse(read(`i18n/locales/${loc}/common2.json`));
      const label = j.editor.toolbar.exportVlxLabel;
      expect(label, `${loc} exportVlxLabel`).toBeTruthy();
      expect(label, `${loc} names the format`).toContain('.mcum');
    }
  });

  it('produces a .mcum payload the importer accepts (and retains legacy .vlx compatibility)', async () => {
    const blob = buildVlxBlob({ name: 'my-project' });
    const text = await blob.text();
    const mcumFile = new File([text], 'my-project.mcum', { type: 'application/json' });
    const payload = await parseVlxFile(mcumFile);
    expect(payload.boards[0].boardKind).toBe('arduino-uno');
    expect(payload.fileGroups['group-arduino-uno'][0].name).toBe('sketch.ino');

    const legacyFile = new File([text], 'legacy-project.vlx', { type: 'application/json' });
    const legacyPayload = await parseVlxFile(legacyFile);
    expect(legacyPayload.boards[0].boardKind).toBe('arduino-uno');
  });

  it('the open dialog accepts .mcum as primary and legacy .vlx', () => {
    expect(PROJECT_FILE_ACCEPT).toContain('.mcum');
    expect(PROJECT_FILE_ACCEPT).toContain('.vlx');
  });

  it('defaults to Spanish (es), renames Account menu to Idioma, and updates Help links', async () => {
    const { DEFAULT_LOCALE, LOCALES } = await import('../i18n/config');
    expect(DEFAULT_LOCALE).toBe('es');
    expect(LOCALES[0]).toBe('es');

    const menuSrc = read('components/editor/EditorMenuBar.tsx');
    expect(menuSrc).toContain("{menu('account', t('editor.menu.language', 'Idioma'), [])}");
    expect(menuSrc).not.toContain('discord.gg');
    expect(menuSrc).not.toContain('/pricing');
    expect(menuSrc).toContain('GITHUB_README_URL');
    expect(menuSrc).toContain('BLOG_URL');

    const projSrc = read('config/project.ts');
    expect(projSrc).toContain('https://blog.walthercuro.com/');
    expect(projSrc).toContain("PROJECT_FILE_EXTENSION = '.mcum'");
  });
});
