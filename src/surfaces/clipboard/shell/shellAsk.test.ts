import { describe, expect, it } from 'vitest';
import { commandRequest, extractCommand, runRequest } from './shellAsk';

describe('extractCommand', () => {
  it('takes the first fenced block, prompts removed', () => {
    expect(extractCommand('Try this:\n```sh\n$ find . -size +1G\n```\nIt lists big files.')).toBe('find . -size +1G');
    expect(extractCommand('```bash\ndu -sh *\n```')).toBe('du -sh *');
    expect(extractCommand('```\nls -la\n```')).toBe('ls -la');
  });

  it('takes a line that is wholly inline code', () => {
    expect(extractCommand('Run:\n`brew upgrade`\nthen restart.')).toBe('brew upgrade');
  });

  it('offers nothing when no command is plainly there', () => {
    expect(extractCommand('It failed because the folder does not exist.')).toBeNull();
    expect(extractCommand('Use the `-f` flag on `rm` carefully.')).toBeNull();
  });
});

describe('what is asked', () => {
  it('asks for one non-interactive command in the folder', () => {
    const r = commandRequest('find files bigger than 1 GB', '~/src');
    expect(r.kind).toBe('command');
    expect(r.prompt).toContain('find files bigger than 1 GB');
    expect(r.prompt).toContain('~/src');
    expect(r.context).toBeNull();
  });

  it('asks to fix a failure and to explain a success, with the run as context', () => {
    expect(runRequest(true, 'ctx').kind).toBe('fix');
    expect(runRequest(false, 'ctx').kind).toBe('explain');
    expect(runRequest(true, 'ctx').context).toBe('ctx');
  });
});
