/**
 * The harness's file system refuses what Rust refuses — so a panel that passes in `dev:web`
 * cannot be one the binary rejects. Each refusal here has its Rust twin named beside it.
 */
import { beforeEach, describe, expect, it } from 'vitest';
import {
  __resetMockFiles,
  MOCK_HOME,
  mockFileAttachment,
  mockFileNoun,
  mockFileOps,
  mockFilesOp,
  mockFilesSearch,
  mockFileVerbApplies,
  mockRunFileVerb,
} from './mockFiles';

beforeEach(() => __resetMockFiles());

const names = (query: string) => mockFilesSearch(query, false).map((hit) => hit.name);

describe('the harness’s file rows', () => {
  it('lists places for ~ alone, in Rust’s order, and finds one by its name', () => {
    expect(names('~').slice(0, 6)).toEqual(['Home', 'Desktop', 'Documents', 'Downloads', 'OneDrive (contoso.com)', 'iCloud Drive']);
    expect(names('~onedr')[0]).toBe('OneDrive (contoso.com)');
    expect(names('~cust')[0]).toBe('Customers');
  });

  it('completes a path by tier and reads fuzzy segments, never guessing inside a cloud folder', () => {
    expect(names('~/src/ma')).toEqual(['mail']);
    expect(names('~/s/di/rea')[0]).toBe('README.md');
    // `~/L/C/One/cus`: the guess stops at the OneDrive folder and offers it.
    expect(names('~/Library/CloudStorage/One/cus')).toEqual(['OneDrive-contoso.com']);
    const cloud = mockFilesSearch('~/Library/CloudStorage/OneDrive-contoso.com/Customers/', false);
    expect(cloud.map((h) => h.display)).toContain('OneDrive (contoso.com) › Customers › Q3 forecast.xlsx');
    expect(cloud.find((h) => h.name === 'Q3 forecast.xlsx')?.dataless).toBe(true);
  });

  it('checks a path as FileNoun::from_wire does', () => {
    expect(() => mockFileNoun('relative.txt')).toThrow('not a full path');
    expect(() => mockFileNoun(`${MOCK_HOME}/src/../src`)).toThrow('climbs');
    expect(() => mockFileNoun(`${MOCK_HOME}/Library/Application Support/com.ataiva.dibs/dibs.db`)).toThrow("Dibs's own");
    expect(() => mockFileNoun(`${MOCK_HOME}/gone.txt`)).toThrow('not there');
    expect(mockFileNoun(`${MOCK_HOME}/src/`)).toEqual({ path: `${MOCK_HOME}/src`, isDir: true });
  });

  it('offers a verb only to the noun it is for, as applies_to_file does', () => {
    const pdf = mockFileNoun(`${MOCK_HOME}/Documents/Q3 report.pdf`);
    const folder = mockFileNoun(`${MOCK_HOME}/Documents`);
    expect(mockFileVerbApplies('files.pdfText', pdf)).toBe(true);
    expect(mockFileVerbApplies('files.pdfText', folder)).toBe(false);
    expect(mockFileVerbApplies('files.eject', mockFileNoun('/Volumes/Backup'))).toBe(true);
    expect(mockFileVerbApplies('files.eject', folder)).toBe(false);
  });

  it('asks before reading a placeholder, and never reads a key out', () => {
    const forecast = mockFileNoun(`${MOCK_HOME}/Library/CloudStorage/OneDrive-contoso.com/Customers/Q3 forecast.xlsx`);
    expect(mockRunFileVerb('files.sha256', 'Copy SHA-256', forecast, false)).toEqual({ type: 'reveal', view: 'files:download:files.sha256' });
    const key = mockFileNoun(`${MOCK_HOME}/.ssh/id_ed25519`);
    expect(() => mockRunFileVerb('files.copyContents', 'Copy contents', key, false)).toThrow('keys or passwords');
    expect(() => mockFileAttachment(`${MOCK_HOME}/src/dibs/.env`, false)).toThrow('keys or passwords');
    expect(() => mockFileAttachment(forecast.path, false)).toThrow('not on this Mac');
  });

  it('never moves over a name and never renames in the vault', () => {
    const moved = mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Downloads/invoice.pdf`, into: `${MOCK_HOME}/Documents`, copy: false });
    expect(moved).toMatchObject({ kind: 'done', path: `${MOCK_HOME}/Documents/invoice.pdf` });
    mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Documents/Q3 report.pdf`, into: `${MOCK_HOME}/Downloads`, copy: true });
    const again = mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Documents/Q3 report.pdf`, into: `${MOCK_HOME}/Downloads`, copy: true });
    expect(again).toMatchObject({ path: `${MOCK_HOME}/Downloads/Q3 report 2.pdf` });
    expect(() => mockFilesOp({ op: 'rename', path: `${MOCK_HOME}/Notes/Plan.md`, name: 'Plan 2.md' })).toThrow('Obsidian');
    expect(() => mockFilesOp({ op: 'rename', path: `${MOCK_HOME}/Documents/invoice.pdf`, name: 'Q3 report.pdf' })).toThrow('already');
    expect(() => mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Library`, into: `${MOCK_HOME}/Documents`, copy: true })).toThrow("Dibs's own");
  });

  // Rust's twins: `a_move_goes_into_the_folder_the_field_names` and
  // `the_vault_and_a_folder_holding_it_are_never_renamed_or_moved_and_no_note_moves_in_or_out`.
  it('reads the folder the field names as Rust does, and moves no note into or out of the vault', () => {
    const moved = mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Downloads/invoice.pdf`, into: '~/src/../Documents/', copy: false });
    expect(moved).toMatchObject({ kind: 'done', path: `${MOCK_HOME}/Documents/invoice.pdf` });
    expect(() => mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Notes/Plan.md`, into: '~/Documents/', copy: false })).toThrow('out of your Obsidian vault');
    expect(() => mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Notes`, into: '~/Documents/', copy: false })).toThrow('holds your Obsidian vault');
    expect(() => mockFilesOp({ op: 'rename', path: `${MOCK_HOME}/Notes`, name: 'Vault' })).toThrow('holds your Obsidian vault');
    expect(mockFilesOp({ op: 'transfer', path: `${MOCK_HOME}/Notes/Plan.md`, into: '~/Documents/', copy: true })).toMatchObject({ kind: 'done' });
  });

  it('records what a tab cannot do, and the Trash says it asks in macOS', () => {
    const readme = mockFileNoun(`${MOCK_HOME}/src/dibs/README.md`);
    expect(mockRunFileVerb('files.trash', 'Move to Trash', readme, false)).toMatchObject({ type: 'toast' });
    mockFilesOp({ op: 'quickLook', path: readme.path });
    expect(mockFileOps().map((o) => o.op)).toEqual(['trashAsked', 'quickLook']);
    // The file is still there: the harness never trashes.
    expect(mockFileNoun(readme.path)).toBeTruthy();
  });
});
