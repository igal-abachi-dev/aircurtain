import type { ReplayTarget } from './api/types';

/** The `ac replay` command that repeats a recorded request from a terminal. */
export function cliCommand(frameId: number, target: ReplayTarget): string {
  return target === 'sandbox' ? `ac replay ${frameId} --sandbox` : `ac replay ${frameId}`;
}
