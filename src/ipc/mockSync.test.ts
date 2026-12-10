/**
 * The harness's sync folder checks refuse what Rust refuses (the providers re-check's #1) — so a
 * picker that passes in `dev:web` cannot be one the binary rejects. Each refusal's Rust twin is
 * named beside it.
 */
import { beforeEach, describe, expect, it } from 'vitest';
import { mockSync, resetMockSync } from './mockSync';
import type { SyncFolderCheck, SyncFolderChoice } from '../surfaces/sync/types';

beforeEach(() => resetMockSync());

const check = (path: string) => mockSync<SyncFolderCheck>('sync_check_folder', { path });
// Confirmed: the seeded Mac syncs with another, and a move asks first (`SyncService::move_folder`).
const set = (path: string) => mockSync<unknown>('sync_set_folder', { path, confirmed: true });

describe('the harness’s sync folder', () => {
  it('passes every choice it offers, a Dibs Sync not made yet included (SyncService::check_folder)', () => {
    for (const choice of mockSync<SyncFolderChoice[]>('sync_folder_choices', {})) {
      expect(check(choice.path).folder).toBe(choice.path);
      expect(() => set(choice.path)).not.toThrow();
    }
  });

  it('refuses a folder that is not there, in words (validate_folder’s Missing)', () => {
    expect(() => check('~/Nowhere/Dibs Sync')).toThrow("can't be the sync folder: that folder does not exist");
    expect(() => set('~/Nowhere/Dibs Sync')).toThrow('does not exist');
  });

  it('refuses ~/Library/CloudStorage and what is directly in it, and places Dibs Sync inside a provider’s own folder (providers::refusal (a))', () => {
    expect(() => check('~/Library/CloudStorage')).toThrow('holds each cloud service');
    expect(check('~/Library/CloudStorage/Dropbox').folder).toBe('~/Library/CloudStorage/Dropbox/Dibs Sync');
  });

  it('refuses a path that is not a full one (SyncService::typed_folder)', () => {
    expect(() => check('Dropbox/Dibs Sync')).toThrow('is not a full path to a folder');
  });
});
