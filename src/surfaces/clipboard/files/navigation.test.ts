import { describe, expect, it } from 'vitest';
import type { FileHit } from '@dibs/api';
import { browseFrom, EMPTY_HISTORY, endsInFolder, folderOf, goBack, goForward, intoFolder, upOne, went } from './navigation';

const folder: FileHit = {
  path: '/Users/me/Library/CloudStorage/OneDrive-contoso.com',
  display: 'OneDrive (contoso.com) · cloud',
  name: 'OneDrive (contoso.com)',
  isDir: true,
  reveals: false,
  source: 'place',
  place: 'cloud',
  field: '~/Library/CloudStorage/OneDrive-contoso.com/',
};
const file: FileHit = { ...folder, path: '/Users/me/src/dibs/README.md', name: 'README.md', isDir: false, place: undefined, field: '~/src/dibs/README.md' };

describe('moving through folders in the field', () => {
  it('goes into a folder by its real path, never the name the row shows', () => {
    expect(intoFolder(folder)).toBe('~/Library/CloudStorage/OneDrive-contoso.com/');
    expect(intoFolder({ ...folder, field: undefined })).toBe('/Users/me/Library/CloudStorage/OneDrive-contoso.com/');
  });

  it('goes up one folder at a time, to ~ and to / and no further', () => {
    expect(upOne('~/src/dibs/')).toBe('~/src/');
    expect(upOne('~/src/mag')).toBe('~/src/');
    expect(upOne('~/src')).toBe('~/');
    expect(upOne('~/')).toBe('~');
    expect(upOne('~')).toBeNull();
    expect(upOne('/usr/local/')).toBe('/usr/');
    expect(upOne('/usr')).toBe('/');
    expect(upOne('/')).toBeNull();
    expect(upOne('what is 2+2')).toBeNull();
  });

  it('lets ← walk up only from a folder path', () => {
    expect(endsInFolder('~/src/')).toBe(true);
    expect(endsInFolder('/usr/')).toBe(true);
    expect(endsInFolder('~/src/mag')).toBe(false);
    expect(endsInFolder('~/')).toBe(false);
    expect(endsInFolder('a/b/')).toBe(false);
  });

  it('goes back and forward like a browser', () => {
    let h = went(EMPTY_HISTORY, '~/');
    h = went(h, '~/src/');
    const back = goBack(h, '~/src/dibs/');
    expect(back?.to).toBe('~/src/');
    const again = goBack(back!.history, '~/src/');
    expect(again?.to).toBe('~/');
    const forward = goForward(again!.history, '~/');
    expect(forward?.to).toBe('~/src/');
    // Somewhere new after going back drops what was ahead.
    const fresh = went(forward!.history, '~/src/');
    expect(fresh.forward).toEqual([]);
    expect(goBack(EMPTY_HISTORY, '~')).toBeNull();
    expect(goForward(EMPTY_HISTORY, '~')).toBeNull();
  });

  it('starts a Move to… in the folder the row is in — never inside a folder being moved', () => {
    expect(folderOf(file)).toBe('~/src/dibs/');
    expect(browseFrom(file)).toBe('~/src/dibs/');
    expect(browseFrom(folder)).toBe('~/Library/CloudStorage/');
  });
});
