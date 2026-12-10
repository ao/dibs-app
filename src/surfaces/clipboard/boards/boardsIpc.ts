/**
 * Boards' calls into the core (`src-tauri/src/boards/commands.rs`), through `src/ipc/client`'s
 * `invoke` and never `@tauri-apps/api` (`tests/architecture.rs`). Every refusal — a name another
 * board holds, the 65th board, a full board — is Rust's own sentence, which the panel shows.
 */
import type { Clip } from '@dibs/api';
import type { BoardAddOutcome } from '@dibs/api/generated/BoardAddOutcome';
import type { BoardRef } from '@dibs/api/generated/BoardRef';
import type { BoardSummary } from '@dibs/api/generated/BoardSummary';
import type { DeletedBoard } from '@dibs/api/generated/DeletedBoard';
import type { Direction } from '@dibs/api/generated/Direction';
import type { RemovedMember } from '@dibs/api/generated/RemovedMember';
import { invoke } from '../../../ipc/client';
import { commandQueue } from '../inTurn';

export type { BoardAddOutcome, BoardRef, BoardSummary, DeletedBoard, Direction, RemovedMember };

/**
 * Every board command, in turn (`inTurn.ts`): they run off the main thread, where two in flight
 * could finish in either order — a move and the one after it, a read and the write before it.
 */
const inTurn = commandQueue();

/**
 * A board command whose caller was told it may still finish has answered after all
 * (`inTurn.ts`): what the panel shows of the boards is to be read again.
 */
export function onBoardsAnsweredLate(listener: () => void): () => void {
  return inTurn.onLate(listener);
}

export function listBoards(): Promise<BoardSummary[]> {
  return inTurn(() => invoke<BoardSummary[]>('boards_list')).then((rows) => rows ?? []);
}

export function createBoard(name: string): Promise<BoardSummary> {
  return inTurn(() => invoke<BoardSummary>('board_create', { name }));
}

export function renameBoard(id: string, name: string): Promise<BoardSummary> {
  return inTurn(() => invoke<BoardSummary>('board_rename', { id, name }));
}

export function moveBoard(id: string, direction: Direction): Promise<boolean> {
  return inTurn(() => invoke<boolean>('board_move', { id, direction }));
}

export function deleteBoard(id: string): Promise<DeletedBoard> {
  return inTurn(() => invoke<DeletedBoard>('board_delete', { id }));
}

export function undoDeleteBoard(): Promise<BoardSummary> {
  return inTurn(() => invoke<BoardSummary>('board_undo_delete'));
}

export function boardClips(id: string): Promise<Clip[]> {
  return inTurn(() => invoke<Clip[]>('board_clips', { id })).then((rows) => rows ?? []);
}

export function addToBoard(boardId: string, clipIds: readonly string[]): Promise<BoardAddOutcome> {
  return inTurn(() => invoke<BoardAddOutcome>('board_add', { boardId, clipIds: [...clipIds] }));
}

export function removeFromBoard(boardId: string, clipId: string): Promise<RemovedMember | null> {
  return inTurn(() => invoke<RemovedMember | null>('board_remove', { boardId, clipId }));
}

export function restoreMember(member: RemovedMember): Promise<BoardSummary> {
  return inTurn(() => invoke<BoardSummary>('board_restore_member', { member }));
}

export function moveClipOnBoard(boardId: string, clipId: string, direction: Direction): Promise<boolean> {
  return inTurn(() => invoke<boolean>('board_move_clip', { boardId, clipId, direction }));
}

export function boardsForClip(clipId: string): Promise<BoardRef[]> {
  return inTurn(() => invoke<BoardRef[]>('boards_for_clip', { clipId })).then((rows) => rows ?? []);
}

/** A refusal, as the panel says it: Rust's own sentence when there is one. */
export function boardError(err: unknown): string {
  return err instanceof Error ? err.message : typeof err === 'string' ? err : 'Something went wrong';
}
