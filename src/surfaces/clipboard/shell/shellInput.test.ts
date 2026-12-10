import { describe, expect, it } from 'vitest';
import { aliasCommand, hasPlaceholder, parseShellInput } from './shellInput';

describe('parseShellInput', () => {
  it('reads nothing as the history', () => {
    expect(parseShellInput('')).toEqual({ kind: 'browse' });
    expect(parseShellInput('   ')).toEqual({ kind: 'browse' });
  });

  it('reads cd as a move of the folder chip, with no process', () => {
    expect(parseShellInput('cd ~/src')).toEqual({ kind: 'cd', path: '~/src' });
    expect(parseShellInput('cd')).toEqual({ kind: 'cd', path: '' });
    expect(parseShellInput("cd 'my folder'")).toEqual({ kind: 'cd', path: "'my folder'" });
  });

  it('runs a cd that is part of something bigger, rather than taking it over', () => {
    expect(parseShellInput('cd /tmp && ls').kind).toBe('command');
    expect(parseShellInput('cd $(mktemp -d)').kind).toBe('command');
    expect(parseShellInput('cdk deploy').kind).toBe('command');
  });

  it('reads a leading bar as a pipe from a clip', () => {
    expect(parseShellInput('| jq .')).toEqual({ kind: 'pipe', command: 'jq .' });
  });

  it('splits a command into its first word and the rest, for aliases', () => {
    expect(parseShellInput('gs -s')).toEqual({ kind: 'command', command: 'gs -s', head: 'gs', rest: '-s' });
  });

  it('keeps every line of a multi-line command', () => {
    const input = parseShellInput('echo a\necho b');
    expect(input).toMatchObject({ kind: 'command', command: 'echo a\necho b' });
  });
});

describe('aliases and placeholders', () => {
  it('appends what follows an alias as arguments', () => {
    expect(aliasCommand('git status', '-s')).toEqual({ command: 'git status -s', query: '' });
    expect(aliasCommand('git status', '')).toEqual({ command: 'git status', query: '' });
  });

  it('hands what follows to {query} when the saved command has one', () => {
    expect(aliasCommand('gh search repos {query}', 'tauri plugin')).toEqual({
      command: 'gh search repos {query}',
      query: 'tauri plugin',
    });
  });

  it('knows a placeholder when it sees one', () => {
    expect(hasPlaceholder('echo {clipboard}')).toBe(true);
    expect(hasPlaceholder('echo {selection} {query}')).toBe(true);
    expect(hasPlaceholder('echo {}')).toBe(false);
  });
});
