/**
 * The panel can be moved from its chrome — in every mode, footer on or off — and from nothing else.
 *
 * The owner's report (FX-DRAG, 2026-10-30): "it should be possible to move [Dibs] popup around the
 * screen once it's open, right now it stays where it has opened and it can be resized only." 0.1.6
 * made the tab strip a drag region, 0.2.0 hid the strip by default, and what was left were bare
 * `data-tauri-drag-region` marks — which Tauri reads as "this element itself", so a footer made of
 * `<span>`s moved the window from the few pixels between them.
 *
 * Every assertion here runs Tauri's own walk (`tauriDrag.testing.ts`, copied from Tauri 2.11.5's
 * `drag.js`), three ways:
 *
 * - **Each handle moves the window**, from every pixel of it that is not a control — through a real
 *   `mousedown`, React's handlers included, so a handler that swallowed the press would show.
 * - **No control does**: the field, the composer, every button, row and tab, and what is inside them.
 * - **Nothing outside the chrome does**: the list, the preview, the answer card, Ask's thread, the note
 *   being written, Settings' controls. Text the user may want to select stays selectable.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./shell/surfaceFake'));

import { ClipboardSurface } from './ClipboardSurface';
import { AskSurface } from '../ask/AskSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import {
  callsTo,
  defaultFakeSettings,
  emitMock,
  fake,
  makeClip,
  resetFake,
  resetShellFake,
  withAiProvider,
} from './shell/surfaceFake';
import { installDragRegionGuards } from '../../ui/dragRegion';
import {
  clickHandlersOn,
  dragsByPath,
  installDragScript,
  pressStartsDrag,
  TOGGLE_MAXIMIZE,
  watchPresses,
  type DragScript,
} from './tauriDrag.testing';

declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as {
  readFileSync(path: string, encoding: string): string;
};

/** Every place the panel may be moved from. Anything that moves it must be inside one of these. */
const CHROME = [
  '.dibs-hub-modes',
  '.dibs-hub-title',
  '.dibs-hub-searchrow',
  '.dibs-hub-hintline',
  '.dibs-hub-footer',
  '.dibs-hub-actionbar',
  '.ask-fieldrow',
  '.ask-footer',
  '.dibs-hub-notehead',
  '.dibs-set-titlerow',
].join(', ');

/** What a press must reach, never the window: Tauri's clickable tags and roles, and anything focusable. */
const CONTROLS = [
  'input',
  'textarea',
  'select',
  'button',
  'a',
  'label',
  'summary',
  '[contenteditable]',
  '[tabindex]',
  ...['button', 'link', 'menuitem', 'tab', 'checkbox', 'radio', 'switch', 'option'].map((r) => `[role="${r}"]`),
].join(', ');

/** Text in the chrome that exists to be selected and copied — the build stamp, for a bug report. */
const SELECTABLE = '.dibs-hub-build';

const CLIPS: Clip[] = [
  makeClip({ id: 'c1', previewText: 'the release notes, important' }),
  makeClip({ id: 'c2', previewText: 'second clip' }),
];

let script: DragScript;
let removeGuards: () => void;

beforeEach(() => {
  resetFake();
  resetShellFake();
  fake.settings = { ...defaultFakeSettings(), 'shell.enabled': true };
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  // Both, as every window has them: Tauri's script on `document`, the page's guards on `<html>`.
  script = installDragScript();
  removeGuards = installDragRegionGuards();
});

afterEach(() => {
  script.remove();
  removeGuards();
});

async function renderHub(): Promise<UserEvent> {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function mode(): string {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')!;
}

async function chord(user: UserEvent, digit: 2 | 3 | 4 | 5, expected: string): Promise<void> {
  await user.keyboard(`{Meta>}${digit}{/Meta}`);
  await waitFor(() => expect(mode()).toBe(expected));
}

function inside(el: Element, selector: string): boolean {
  return el.closest(selector) !== null;
}

function describeEl(el: Element): string {
  const cls = el.getAttribute('class');
  const text = (el.textContent ?? '').trim().slice(0, 40);
  return `<${el.tagName.toLowerCase()}${cls ? ` class="${cls}"` : ''}> “${text}”`;
}

/**
 * The three properties, over the whole document as it stands. `handles` are the chrome rows this
 * screen must offer; each must be on screen and move the window from every non-control part of it.
 */
function expectMovableFromChromeOnly(handles: readonly string[]): void {
  const all = Array.from(document.body.querySelectorAll('*'));

  // 1. Each handle moves the window — from itself and from every descendant that is not a control,
  //    not inside one, and not opted out. Through a real press, so a swallowed mousedown fails here.
  for (const selector of handles) {
    const found = Array.from(document.querySelectorAll(selector));
    expect(found.length, `${selector} is on screen`).toBeGreaterThan(0);
    for (const handle of found) {
      expect(inside(handle, CONTROLS), `${selector} is not itself inside a control`).toBe(false);
      const parts = [handle, ...Array.from(handle.querySelectorAll('*'))].filter(
        (el) => !inside(el, CONTROLS) && !inside(el, '[data-tauri-drag-region="false"]'),
      );
      for (const part of parts) {
        expect(pressStartsDrag(script, part), `a press on ${describeEl(part)} in ${selector} moves the panel`).toBe(true);
      }
    }
  }

  // 2. No control moves it, nor anything inside one: the field keeps its caret, selection and IME,
  //    a button clicks, a row clicks, double-clicks and drags out.
  for (const el of all) {
    if (!inside(el, CONTROLS)) continue;
    expect(dragsByPath(el), `a press on the control ${describeEl(el)} stays with it`).toBe(false);
  }

  // 3. Nothing outside the chrome moves it — the list, a preview, an answer, Ask's thread, a note.
  for (const el of all) {
    if (dragsByPath(el)) {
      expect(inside(el, CHROME), `${describeEl(el)} moves the panel, and it is not chrome`).toBe(true);
    }
  }

  // And the text in the chrome that is there to be copied stays selectable.
  for (const el of Array.from(document.querySelectorAll(SELECTABLE))) {
    expect(dragsByPath(el), `${describeEl(el)} stays selectable`).toBe(false);
  }

  // 4. Nothing in a drag region waits for a click it can never get: a press there moves the window
  //    and the drag takes the mouse-up, so an `onClick` on a `<span>` would do nothing, silently.
  for (const el of all) {
    if (clickHandlersOn(el).length === 0) continue;
    if (!inside(el, '[data-tauri-drag-region]:not([data-tauri-drag-region="false"])')) continue;
    for (const part of [el, ...Array.from(el.querySelectorAll('*'))]) {
      expect(
        dragsByPath(part),
        `${describeEl(el)} has ${clickHandlersOn(el).join(', ')}, and a press on ${describeEl(part)} moves the window instead`,
      ).toBe(false);
    }
  }
}

describe.each([
  { footer: true, label: 'with the footer on' },
  { footer: false, label: 'with the footer off' },
])('the panel moves from its chrome, $label', ({ footer }) => {
  const footerRow = footer ? ['.dibs-hub-footer'] : [];

  beforeEach(() => {
    fake.settings['appearance.showFooter'] = footer;
  });

  function expectNoHubFooter(): void {
    if (!footer) expect(document.querySelector('.dibs-hub-root > .dibs-hub-footer')).toBeNull();
  }

  it('in All: the title, the field’s row, the hint line, the footer and the action bar', async () => {
    await renderHub();
    expectNoHubFooter();
    expectMovableFromChromeOnly(['.dibs-hub-title', '.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in All with something typed, the hint line gone and the title off', async () => {
    fake.settings['appearance.showTitle'] = false;
    const user = await renderHub();
    await user.type(screen.getByLabelText('Search everything'), 'release');
    await waitFor(() => expect(document.querySelector('.dibs-hub-hintline')).toBeNull());
    expect(document.querySelector('.dibs-hub-title')).toBeNull();
    expectMovableFromChromeOnly(['.dibs-hub-searchrow', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in Clips, with the preview open beside the list', async () => {
    fake.settings['appearance.previewAutoOpen'] = true;
    const user = await renderHub();
    await chord(user, 2, 'clips');
    await waitFor(() => expect(document.querySelector('.dibs-hub-preview')).not.toBeNull());
    expectMovableFromChromeOnly(['.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in Apps', async () => {
    const user = await renderHub();
    await chord(user, 3, 'apps');
    expectMovableFromChromeOnly(['.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in Notes, the list', async () => {
    const user = await renderHub();
    await chord(user, 4, 'notes');
    await waitFor(() => expect(callsTo('list_notes').length).toBeGreaterThan(0));
    expectMovableFromChromeOnly(['.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in Notes, with a note open: its title row and its own footer, which no setting hides', async () => {
    const user = await renderHub();
    await chord(user, 4, 'notes');
    await waitFor(() => expect(callsTo('list_notes').length).toBeGreaterThan(0));
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText('Note')));
    // No field above the editor: its title row is the top of the panel.
    expect(document.querySelector('.dibs-hub-searchrow')).toBeNull();
    expectMovableFromChromeOnly(['.dibs-hub-notehead', '.dibs-hub-noteeditor .dibs-hub-footer', '.dibs-hub-actionbar']);
  });

  it('in Ask while Ask AI is off: the chip’s row and the action bar', async () => {
    const user = await renderHub();
    await chord(user, 5, 'ask');
    await screen.findByRole('region', { name: 'Ask AI is off' });
    expectMovableFromChromeOnly(['.dibs-hub-chiprow', '.dibs-hub-actionbar']);
  });

  it('in Ask with an answer on screen: the composer’s row and Ask’s footer — and never the answer', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    invalidateProviderCatalogue();
    const user = await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));
    const composer = (await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement;
    await user.type(composer, 'why is the sky blue');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const sent = callsTo('ask_send').at(-1)!.args;
    const conversationId = String(sent.conversationId);
    const turnId = typeof sent.turnId === 'string' ? sent.turnId : undefined;
    act(() => {
      emitMock('ai:delta', { conversationId, turnId, delta: 'Rayleigh scattering.' });
      emitMock('ai:done', { conversationId, turnId });
    });
    const reply = await screen.findByText('Rayleigh scattering.');

    expectMovableFromChromeOnly(['.ask-fieldrow', '.ask-footer', '.dibs-hub-actionbar']);
    // The reply is text to select and copy, never a handle.
    expect(dragsByPath(reply)).toBe(false);
    expect(pressStartsDrag(script, reply)).toBe(false);
  });

  it('in the ! shell', async () => {
    const user = await renderHub();
    await user.type(screen.getByLabelText('Search everything'), '!');
    await screen.findByRole('listbox', { name: 'Shell commands' });
    expectMovableFromChromeOnly(['.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('in Settings, from the title row — over a footer it covers — and never from the scroller under it', async () => {
    const user = await renderHub();
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    const search = await screen.findByLabelText('Search settings');
    expectMovableFromChromeOnly(['.dibs-set-titlerow']);
    // The sidebar's controls are still controls.
    expect(pressStartsDrag(script, search)).toBe(false);
    expect(pressStartsDrag(script, screen.getByRole('button', { name: /Done/ }))).toBe(false);
    // The sections scroll, and a press on their scrollbar is a press on the scroller itself: it
    // moved the window when the scroller was the sidebar and the sidebar was a drag region (#12).
    const nav = screen.getByRole('tablist', { name: 'Settings sections' });
    expect(pressStartsDrag(script, nav)).toBe(false);
    expect(pressStartsDrag(script, document.querySelector('.dibs-set-sidebar')!)).toBe(false);
  });

  it('with the tab strip drawn (ui.showTabs)', async () => {
    fake.settings['ui.showTabs'] = true;
    await renderHub();
    expectMovableFromChromeOnly(['.dibs-hub-modes', '.dibs-hub-searchrow', '.dibs-hub-hintline', ...footerRow, '.dibs-hub-actionbar']);
  });

  it('with the field switched off (appearance.showSearch): the strip comes back, and moves it', async () => {
    fake.settings['appearance.showSearch'] = false;
    await renderHub();
    expect(document.querySelector('.dibs-hub-searchrow')).toBeNull();
    expectMovableFromChromeOnly(['.dibs-hub-modes', ...footerRow, '.dibs-hub-actionbar']);
  });
});

describe('the controls in the chrome stay controls', () => {
  it('the field takes the press, so its caret, selection and input method are its own', async () => {
    await renderHub();
    const field = screen.getByLabelText('Search everything');
    expect(dragsByPath(field)).toBe(false);
    const press = new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0, detail: 1 });
    field.dispatchEvent(press);
    // Tauri cancels the press it turns into a drag; the field's must reach the field.
    expect(press.defaultPrevented).toBe(false);
    expect(script.invoked).toEqual([]);
  });

  it('the action bar’s buttons still click, and its empty middle moves the panel', async () => {
    const user = await renderHub();
    const bar = screen.getByRole('toolbar', { name: 'Dibs actions' });
    expect(pressStartsDrag(script, bar)).toBe(true);
    for (const name of ['Settings', 'About', 'Clear…', 'Quit']) {
      expect(dragsByPath(screen.getByRole('button', { name }))).toBe(false);
    }
    script.invoked.length = 0;
    await user.click(screen.getByRole('button', { name: 'About' }));
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    expect(script.invoked).toEqual([]);
  });

  it('a row still takes its own press, and a double-click on it is the row’s', async () => {
    const user = await renderHub();
    const row = screen.getAllByRole('option')[0]!;
    expect(dragsByPath(row)).toBe(false);
    await user.dblClick(row);
    expect(script.invoked).toEqual([]);
  });
});

describe('the Ask window', () => {
  it('moves from its footer — an undecorated window that cannot be moved is a trap', async () => {
    // `tauri.conf.json`'s second window loads `?surface=ask`: AskSurface alone, with the composer
    // alone at its top. Every route shows the hub today, but the window is built and kept warm.
    render(<AskSurface />);
    await screen.findByLabelText('Ask AI');
    expectMovableFromChromeOnly(['.ask-footer']);
  });
});

describe('a double-click on the chrome leaves the keyboard where it was (re-check #10)', () => {
  /**
   * Tauri's script cancels the first press of a click and, on macOS, returns from the second
   * without cancelling it — and ignores a third. The browser then moved the focus out of the field
   * and selected a word, so the next keys typed nowhere and ↵ pasted the top row. The page's guard
   * cancels every later press in a drag region (`ui/dragRegion.ts`); user-event honours a
   * cancelled press the way WebKit does, by leaving the focus alone.
   */
  async function expectFieldKeepsFocus(user: UserEvent, field: HTMLElement, place: Element, clicks: 2 | 3) {
    field.focus();
    expect(document.activeElement).toBe(field);
    const watch = watchPresses();
    if (clicks === 2) await user.dblClick(place);
    else await user.tripleClick(place);
    watch.remove();
    expect(document.activeElement, `the field still has the keyboard after ${clicks} clicks on ${describeEl(place)}`).toBe(field);
    // user-event numbers the presses of a run as WebKit does (`detail`); every one after the first
    // reaches the page — Tauri's script lets it through — and every one is cancelled.
    const later = watch.presses.filter((p) => p.detail >= 2);
    expect(later.length, 'the later presses reached the page').toBeGreaterThanOrEqual(clicks - 1);
    expect(later.every((p) => p.cancelled), 'every later press is cancelled').toBe(true);
    // And the double-click never asked for the zoom: its mouse-up stopped short of the script.
    expect(script.invoked).not.toContain(TOGGLE_MAXIMIZE);
  }

  it('on the hint line, the footer, the field’s row and the action bar: the search field keeps it', async () => {
    const user = await renderHub();
    const field = screen.getByLabelText('Search everything');
    for (const place of [
      document.querySelector('.dibs-hub-hintline')!,
      document.querySelector('.dibs-hub-root > .dibs-hub-footer .dibs-hub-count')!,
      document.querySelector('.dibs-hub-searchrow .dibs-hub-glyph')!,
      screen.getByRole('toolbar', { name: 'Dibs actions' }),
    ]) {
      await expectFieldKeepsFocus(user, field, place, 2);
      await expectFieldKeepsFocus(user, field, place, 3);
    }
    // A double-click in the field itself is the field's: its word selection is untouched.
    const watch = watchPresses();
    await user.dblClick(field);
    watch.remove();
    const inField = watch.presses.filter((p) => p.detail >= 2);
    expect(inField.length).toBeGreaterThanOrEqual(1);
    expect(inField.every((p) => !p.cancelled)).toBe(true);
  });

  it('on a note’s footer: the note body keeps it', async () => {
    const user = await renderHub();
    await chord(user, 4, 'notes');
    await waitFor(() => expect(callsTo('list_notes').length).toBeGreaterThan(0));
    await user.keyboard('{Meta>}n{/Meta}');
    const body = screen.getByLabelText('Note');
    await waitFor(() => expect(document.activeElement).toBe(body));
    await expectFieldKeepsFocus(user, body, document.querySelector('.dibs-hub-noteeditor .dibs-hub-footer .dibs-hub-count')!, 2);
  });

  it('on Ask’s footer: the composer keeps it', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    invalidateProviderCatalogue();
    const user = await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));
    const composer = await screen.findByLabelText('Ask AI');
    await expectFieldKeepsFocus(user, composer, document.querySelector('.ask-footer-hints')!, 2);
  });
});

describe('a Settings field’s draft is kept when the pane closes over it (re-check #24)', () => {
  /**
   * A press on the title row moves the window and so cancels the press, which leaves the focus —
   * and a text setting's draft — where it was: no blur, so no commit. ⎋ then closed the pane with
   * the draft in it and dropped it. The field commits a draft it still holds when it goes away, as
   * the long-text field already did for ⎋.
   */
  it('typed, then the title row pressed, then ⎋: the setting is written', async () => {
    const user = await renderHub();
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    await user.type(await screen.findByLabelText('Search settings'), 'Join stack');
    const field = (await screen.findByLabelText('Join stack items with')) as HTMLInputElement;
    await user.clear(field);
    await user.type(field, ' | ');
    const before = callsTo('set_setting').length;

    await user.click(screen.getByRole('heading', { name: 'Settings' }));
    expect(document.activeElement, 'the press on the handle left the focus in the field').toBe(field);
    expect(callsTo('set_setting')).toHaveLength(before);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByLabelText('Search settings')).toBeNull());
    await waitFor(() =>
      expect(callsTo('set_setting').at(-1)?.args).toEqual({ key: 'stacks.joinSeparator', value: ' | ' }),
    );
  });
});

describe('the stylesheets agree (re-check #10, #12)', () => {
  const TOKENS = readFileSync(`${process.cwd()}/src/ui/tokens.css`, 'utf8');
  const SETTINGS = readFileSync(`${process.cwd()}/src/surfaces/settings/settings.css`, 'utf8');

  /** The declarations of the first rule whose selector list is exactly `selector`. */
  function rule(css: string, selector: string): string {
    const at = css.indexOf(`\n${selector} {`);
    expect(at, `a rule for ${selector}`).toBeGreaterThanOrEqual(0);
    return css.slice(at, css.indexOf('}', at));
  }

  it('a deep drag region is unselectable, and its fields and a "false" opt-out are not', () => {
    expect(rule(TOKENS, "[data-tauri-drag-region='deep']")).toMatch(/-webkit-user-select: none;[\s\S]*\buser-select: none;/);
    const back = rule(
      TOKENS,
      "[data-tauri-drag-region='deep'] :is(input, textarea, [contenteditable]:not([contenteditable='false'])),\n[data-tauri-drag-region='false']",
    );
    expect(back).toMatch(/-webkit-user-select: text;[\s\S]*\buser-select: text;/);
  });

  it('the Settings sidebar does not scroll; its sections do, under the title row', () => {
    const sidebar = rule(SETTINGS, '.dibs-set-sidebar');
    expect(sidebar).not.toMatch(/overflow(-y)?: auto/);
    expect(sidebar).toMatch(/overflow: hidden/);
    expect(rule(SETTINGS, '.dibs-set-nav')).toMatch(/overflow-y: auto/);
  });
});
