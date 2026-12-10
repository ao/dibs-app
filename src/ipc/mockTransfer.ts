/**
 * The browser harness's import and export (`src-tauri/src/import/commands.rs`,
 * `src-tauri/src/export/commands.rs`): canned answers in the commands' own shapes, so Settings ›
 * Storage's Import and Export rows can be worked in `npm run dev:web` with no Mac. Nothing is
 * imported into the fixture history — the import's work is Rust's, and it is tested there.
 */
import type { ExportReport, FoundSource, ImportOutcome, ImportReport, UndoneImport } from '@dibs/api';
import { emitMock } from './events';

let undone = new Set<string>();

export function resetMockTransfer(): void {
  undone = new Set();
}

function report(batch: string): ImportReport {
  return {
    source: 'maccy',
    batch,
    added: 20,
    pinned: 2,
    alreadyHere: 3,
    snippetsAdded: 0,
    snippetsAlreadyHere: 0,
    snippetsRefused: 0,
    private: 0,
    passwordManagers: 0,
    ignoredApps: 1,
    outsideAllowlist: 0,
    ignoredPatterns: 0,
    typesNotRecorded: 0,
    deletedHere: 0,
    tooLarge: 0,
    noRoom: 0,
    tooOld: 0,
    unreadable: 0,
    cancelled: false,
    failed: false,
    keepDays: 7,
  };
}

/**
 * `paused` is `clipboard.capturePaused`, as `mock.ts` holds it: Rust refuses an import while capture
 * is paused (`import::commands::refuse_while_paused`), before it starts, and so does the harness.
 */
export function mockTransfer(cmd: string, args: Record<string, unknown>, keepDays: number, paused = false): unknown {
  switch (cmd) {
    case 'import_sources':
      return [{ source: 'maccy', name: 'Maccy', quitFirst: false, oldVersion: false }] satisfies FoundSource[];
    case 'import_from': {
      // Rust rejects with the kind itself (`ImportError::kind`), which `transferCopy` says.
      if (paused) throw new Error('paused');
      const batch = `mock-batch-${Date.now()}`;
      emitMock('transfer:progress', { done: 23, total: 24 });
      emitMock('history:imported', { added: 20, removed: 0 });
      return { kind: 'done', report: { ...report(batch), keepDays } } satisfies ImportOutcome;
    }
    case 'import_choose_folder':
      return '/Users/you/Library/Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy';
    case 'undo_import': {
      const batch = String(args.batch ?? '');
      const first = !undone.has(batch);
      undone.add(batch);
      emitMock('history:imported', { added: 0, removed: first ? 20 : 0 });
      return { clips: first ? 20 : 0, snippets: 0, keepDays } satisfies UndoneImport;
    }
    case 'transfer_cancel':
      return undefined;
    case 'export_history':
      return {
        folder: '/Users/you/Documents/Dibs export 2026-11-04 14.02',
        clips: 999,
        notes: 4,
        snippets: 3,
        hiddenClips: 2,
        hiddenSnippets: 0,
        unreadable: 0,
        cancelled: false,
        failed: null,
      } satisfies ExportReport;
    default:
      throw new Error(`mockTransfer: ${cmd}`);
  }
}
