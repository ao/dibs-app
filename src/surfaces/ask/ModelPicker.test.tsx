/**
 * ⌘M, on its own: every provider under a header that says how it stands, and the key verb
 * each one needs — the user's "i can't toggle to other providers and see what is configured or
 * not", answered where the providers are chosen.
 */
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { ModelPicker } from './ModelPicker';
import type { AiProviderInfo } from './types';

const CATALOGUE: AiProviderInfo[] = [
  {
    id: 'gemini',
    name: 'Google Gemini',
    configured: false,
    keyStored: false,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    models: [],
    error: null,
  },
  {
    id: 'anthropic',
    name: 'Anthropic',
    configured: true,
    keyStored: true,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    models: [
      { id: 'claude-opus-5', label: 'Opus 5', local: false },
      { id: 'claude-sonnet-5', label: 'Sonnet 5', local: false },
    ],
    error: null,
  },
  {
    id: 'compatible',
    name: 'OpenAI-compatible',
    configured: true,
    keyStored: false,
    requiresKey: false,
    local: true,
    endpointObjection: null,
    models: [{ id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true }],
    error: null,
  },
];

function renderPicker(providers: AiProviderInfo[] = CATALOGUE) {
  const onPick = vi.fn();
  const onKey = vi.fn();
  const user = userEvent.setup();
  render(
    <ModelPicker
      providers={providers}
      current={{ provider: 'anthropic', model: 'claude-opus-5' }}
      onPick={onPick}
      onKey={onKey}
      onRefresh={() => {}}
      refreshing={false}
    />,
  );
  return { onPick, onKey, user, dialog: screen.getByRole('dialog', { name: 'Choose a provider and model' }) };
}

/** A provider's header, found by its name. */
function header(dialog: HTMLElement, name: string): HTMLElement {
  const found = within(dialog)
    .getAllByText(name)
    .map((el) => el.closest('.dibs-row-header'))
    .find((el): el is HTMLElement => el instanceof HTMLElement);
  if (!found) throw new Error(`no header for ${name}`);
  return found;
}

describe('ModelPicker — provider headers', () => {
  it('gives every provider a header with its status, including one with nothing to list', () => {
    const { dialog } = renderPicker();
    expect(header(dialog, 'Google Gemini')).toHaveTextContent('No key');
    expect(header(dialog, 'Anthropic')).toHaveTextContent('Key saved');
    expect(header(dialog, 'OpenAI-compatible')).toHaveTextContent('No key needed (local)');
    // Headers label the choices; they are not choices.
    expect(within(dialog).getAllByRole('option').map((o) => o.textContent)).toEqual([
      expect.stringContaining('Opus 5'),
      expect.stringContaining('Sonnet 5'),
      expect.stringContaining('Llama 3.3 70B'),
    ]);
  });

  it('offers a keyless provider its key, for that provider', async () => {
    const { dialog, onKey, onPick, user } = renderPicker();
    await user.click(within(header(dialog, 'Google Gemini')).getByRole('button', { name: 'Add key for Google Gemini' }));
    expect(onKey).toHaveBeenCalledWith('gemini');
    expect(onPick).not.toHaveBeenCalled();
  });

  it('offers to replace a key that is already stored', async () => {
    // `openKeyPrompt` used to be reachable only while a key was missing, so a key that had
    // stopped working could not be swapped from Ask at all.
    const { dialog, onKey, user } = renderPicker();
    await user.click(within(header(dialog, 'Anthropic')).getByRole('button', { name: 'Replace key for Anthropic' }));
    expect(onKey).toHaveBeenCalledWith('anthropic');
  });

  it('offers no key where a key cannot help', () => {
    const { dialog } = renderPicker();
    expect(within(header(dialog, 'OpenAI-compatible')).queryByRole('button')).toBeNull();
  });

  it('says a stored key was rejected, in the provider’s own words', () => {
    const rejected = CATALOGUE.map((p) =>
      p.id === 'anthropic'
        ? { ...p, models: [], error: 'anthropic returned 401: authentication_error: invalid x-api-key' }
        : p,
    );
    const { dialog } = renderPicker(rejected);
    expect(header(dialog, 'Anthropic')).toHaveTextContent(
      'Key rejected — anthropic returned 401: authentication_error: invalid x-api-key',
    );
    expect(within(header(dialog, 'Anthropic')).getByRole('button', { name: 'Replace key for Anthropic' })).toBeInTheDocument();
  });
});

describe('ModelPicker — the keyboard', () => {
  it('picks the first model on ↵, never the header above it', async () => {
    // The list opens on a header — Gemini's — and "open ⌘M, ↵" must still mean a model.
    const { onPick, onKey, user } = renderPicker();
    await user.keyboard('{Enter}');
    expect(onPick).toHaveBeenCalledWith({ provider: 'anthropic', model: 'claude-opus-5' });
    expect(onKey).not.toHaveBeenCalled();
  });

  it('keeps the fast path: three letters of a model, ↵', async () => {
    const { dialog, onPick, user } = renderPicker();
    await user.type(within(dialog).getByLabelText('Filter models…'), 'lla');
    await user.keyboard('{Enter}');
    expect(onPick).toHaveBeenCalledWith({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('steps from one provider’s models to the next over the header between them', async () => {
    const { onPick, user } = renderPicker();
    await user.keyboard('{ArrowDown}{ArrowDown}{Enter}');
    expect(onPick).toHaveBeenCalledWith({ provider: 'compatible', model: 'llama3.3:70b' });
  });

  it('reaches a header’s key action with Tab and ↵ rather than by mouse only', async () => {
    const { onKey, onPick, user } = renderPicker();
    await user.tab();
    expect(screen.getByRole('button', { name: 'Add key for Google Gemini' })).toHaveFocus();
    await user.keyboard('{Enter}');
    expect(onKey).toHaveBeenCalledWith('gemini');
    expect(onPick).not.toHaveBeenCalled();
  });

  it('counts models, not headers', () => {
    const { dialog } = renderPicker();
    expect(within(dialog).getByText(/^3 models/)).toBeInTheDocument();
  });
});
