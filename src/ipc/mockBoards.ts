/**
 * The browser harness's boards (`src-tauri/src/boards/`, `store::boards`), in memory.
 *
 * It refuses what Rust refuses — a name another live board holds (by the same fold), the 65th
 * board, a full board — and keeps what Rust keeps: a board holds clips by **hash**, so a clip on two
 * boards is one clip, a deleted board waits for ⌘Z with its clips, and nothing here deletes a clip.
 * The order keys are plain numbers: the harness has no second Mac to merge with, and what it must
 * mirror is the order a user sees, not `boards::order`'s strings.
 */
import type { Clip } from '@dibs/api';
import type { BoardAddOutcome } from '@dibs/api/generated/BoardAddOutcome';
import type { BoardRef } from '@dibs/api/generated/BoardRef';
import type { BoardSummary } from '@dibs/api/generated/BoardSummary';
import type { DeletedBoard } from '@dibs/api/generated/DeletedBoard';
import type { RemovedMember } from '@dibs/api/generated/RemovedMember';

/** `store::boards::MAX_BOARDS` and `MAX_CLIPS_PER_BOARD`. */
const MAX_BOARDS = 64;
const MAX_CLIPS_PER_BOARD = 1000;
const NAME_MAX_CHARS = 64;

interface Member {
  hash: string;
  position: number;
  addedAt: string;
}

interface Board {
  id: string;
  name: string;
  position: number;
  updatedAt: string;
  deletedAt: number | null;
  members: Member[];
}

let boards: Board[] = [];
let sequence = 0;

export function resetMockBoards(): void {
  boards = [];
  sequence = 0;
}

/** The deleted boards waiting for ⌘Z — `trash::held`'s `boards`. */
export function heldMockBoards(): number {
  return boards.filter((b) => b.deletedAt !== null).length;
}

/** "Erase deleted items now" (`trash::erase_window`): the deleted boards go for good. */
export function eraseHeldMockBoards(): number {
  const held = heldMockBoards();
  boards = boards.filter((b) => b.deletedAt === null);
  return held;
}

/** "Erase everything" (`boards::forget_with_history`, owner ruling 3): every board, names and all. */
export function forgetMockBoards(): void {
  boards = [];
}

/** `store::boards::fold_name`: case, width, spaces. */
function fold(name: string): string {
  let out = '';
  for (const ch of name.trim().split(/\s+/u).join(' ')) {
    const code = ch.codePointAt(0) ?? 0;
    out += code >= 0xff01 && code <= 0xff5e ? String.fromCodePoint(code - 0xfee0) : ch;
  }
  return out.toLowerCase();
}

function clean(name: unknown): string {
  const trimmed = String(name ?? '').trim();
  if (trimmed === '') throw new Error('A board needs a name');
  return [...trimmed].slice(0, NAME_MAX_CHARS).join('').trimEnd();
}

const live = () => boards.filter((b) => b.deletedAt === null).sort((a, b) => a.position - b.position || a.id.localeCompare(b.id));
const stamp = () => new Date().toISOString();

function holder(name: string, except: string | null): Board | undefined {
  return live().find((b) => b.id !== except && fold(b.name) === fold(name));
}

function requireBoard(id: unknown): Board {
  const board = live().find((b) => b.id === id);
  if (!board) throw new Error('That board is gone');
  return board;
}

function summary(board: Board, clips: readonly Clip[]): BoardSummary {
  const present = board.members
    .slice()
    .sort((a, b) => a.position - b.position || a.hash.localeCompare(b.hash))
    .map((m) => clips.find((c) => c.hash === m.hash))
    .filter((c): c is Clip => c !== undefined);
  const first = present[0]?.previewText.split(/\s+/u).join(' ').trim().slice(0, 120);
  return {
    id: board.id,
    name: board.name,
    clipCount: present.length,
    firstPreview: first === undefined || first === '' ? null : first,
    updatedAt: board.updatedAt,
  };
}

function freeName(name: string, except: string | null): string {
  if (!holder(name, except)) return name;
  for (let n = 2; ; n++) {
    const suffix = ` (${n})`;
    const candidate = `${[...name].slice(0, NAME_MAX_CHARS - suffix.length).join('').trimEnd()}${suffix}`;
    if (!holder(candidate, except)) return candidate;
  }
}

export interface MockBoardsDeps {
  /** The live clips, as the mock's history holds them. */
  readonly clips: () => readonly Clip[];
}

export function mockBoards(cmd: string, args: Record<string, unknown>, deps: MockBoardsDeps): unknown {
  const clips = deps.clips();
  switch (cmd) {
    case 'boards_list':
      return live().map((b) => summary(b, clips));
    case 'board_create': {
      const name = clean(args.name);
      const taken = holder(name, null);
      if (taken) throw new Error(`There is already a board called ${taken.name}`);
      if (live().length >= MAX_BOARDS) throw new Error(`Dibs keeps at most ${MAX_BOARDS} boards — delete one to make another`);
      sequence += 1;
      const board: Board = {
        id: `board-${sequence}`,
        name,
        position: Math.max(0, ...live().map((b) => b.position)) + 1,
        updatedAt: stamp(),
        deletedAt: null,
        members: [],
      };
      boards.push(board);
      return summary(board, clips);
    }
    case 'board_rename': {
      const board = requireBoard(args.id);
      const name = clean(args.name);
      const taken = holder(name, board.id);
      if (taken) throw new Error(`There is already a board called ${taken.name}`);
      board.name = name;
      board.updatedAt = stamp();
      return summary(board, clips);
    }
    case 'board_move': {
      const list = live();
      const at = list.findIndex((b) => b.id === args.id);
      if (at < 0) throw new Error('That board is gone');
      const other = list[args.direction === 'up' ? at - 1 : at + 1];
      if (!other) return false;
      [list[at]!.position, other.position] = [other.position, list[at]!.position];
      return true;
    }
    case 'board_delete': {
      const board = requireBoard(args.id);
      const s = summary(board, clips);
      board.deletedAt = Date.now() + sequence++;
      return { id: board.id, name: board.name, clipCount: s.clipCount } satisfies DeletedBoard;
    }
    case 'board_undo_delete': {
      const deleted = boards.filter((b) => b.deletedAt !== null).sort((a, b) => (b.deletedAt ?? 0) - (a.deletedAt ?? 0))[0];
      if (!deleted) throw new Error('Nothing to put back');
      if (live().length >= MAX_BOARDS) throw new Error(`Dibs keeps at most ${MAX_BOARDS} boards — delete one to make another`);
      deleted.name = freeName(deleted.name, deleted.id);
      deleted.deletedAt = null;
      return summary(deleted, clips);
    }
    case 'board_clips': {
      const board = requireBoard(args.id);
      return board.members
        .slice()
        .sort((a, b) => a.position - b.position || a.hash.localeCompare(b.hash))
        .map((m) => clips.find((c) => c.hash === m.hash))
        .filter((c): c is Clip => c !== undefined);
    }
    case 'board_add': {
      const board = requireBoard(args.boardId);
      const ids = Array.isArray(args.clipIds) ? args.clipIds.map(String) : [];
      let added = 0;
      let already = 0;
      let refused = 0;
      let missing = 0;
      const fresh: string[] = [];
      for (const id of ids) {
        const clip = clips.find((c) => c.id === id);
        if (!clip) missing += 1;
        else if (board.members.some((m) => m.hash === clip.hash) || fresh.includes(clip.hash)) already += 1;
        else if (board.members.length + fresh.length >= MAX_CLIPS_PER_BOARD) refused += 1;
        else fresh.push(clip.hash);
      }
      if (refused > 0 && fresh.length === 0 && already === 0) throw new Error(`${board.name} holds at most ${MAX_CLIPS_PER_BOARD} clips`);
      // The first given ends on top.
      const top = Math.min(0, ...board.members.map((m) => m.position));
      fresh.forEach((hash, i) => board.members.push({ hash, position: top - fresh.length + i, addedAt: stamp() }));
      added = fresh.length;
      if (added > 0) board.updatedAt = stamp();
      return { board: summary(board, clips), added, already, refused, missing } satisfies BoardAddOutcome;
    }
    case 'board_remove': {
      const board = boards.find((b) => b.id === args.boardId && b.deletedAt === null);
      const clip = clips.find((c) => c.id === args.clipId);
      if (!clip) throw new Error('That clip is gone');
      if (!board) return null;
      const at = board.members.findIndex((m) => m.hash === clip.hash);
      if (at < 0) return null;
      const [member] = board.members.splice(at, 1);
      return { boardId: board.id, clipHash: member!.hash, position: String(member!.position), addedAt: member!.addedAt } satisfies RemovedMember;
    }
    case 'board_restore_member': {
      const member = args.member as RemovedMember;
      const board = requireBoard(member.boardId);
      // Refused once the clip is erased, as Rust refuses it: a membership put back for nothing
      // would put the next copy of the same text on the board.
      if (!clips.some((c) => c.hash === member.clipHash)) throw new Error('That clip is gone');
      if (!board.members.some((m) => m.hash === member.clipHash)) {
        if (board.members.length >= MAX_CLIPS_PER_BOARD) throw new Error(`${board.name} holds at most ${MAX_CLIPS_PER_BOARD} clips`);
        board.members.push({ hash: member.clipHash, position: Number(member.position) || 0, addedAt: member.addedAt });
      }
      return summary(board, clips);
    }
    case 'board_move_clip': {
      const board = requireBoard(args.boardId);
      const clip = clips.find((c) => c.id === args.clipId);
      if (!clip) throw new Error('That clip is gone');
      const visible = board.members
        .filter((m) => clips.some((c) => c.hash === m.hash))
        .sort((a, b) => a.position - b.position || a.hash.localeCompare(b.hash));
      const at = visible.findIndex((m) => m.hash === clip.hash);
      if (at < 0) throw new Error('That clip is gone');
      const other = visible[args.direction === 'up' ? at - 1 : at + 1];
      if (!other) return false;
      [visible[at]!.position, other.position] = [other.position, visible[at]!.position];
      return true;
    }
    case 'boards_for_clip': {
      const clip = clips.find((c) => c.id === args.clipId);
      if (!clip) return [];
      return live()
        .filter((b) => b.members.some((m) => m.hash === clip.hash))
        .map((b): BoardRef => ({ id: b.id, name: b.name }));
    }
    default:
      throw new Error(`mock IPC: mockBoards has no arm for '${cmd}'`);
  }
}
