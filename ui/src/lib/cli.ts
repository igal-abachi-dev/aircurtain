import type { ReplayTarget } from './api/types';

/** The `aircurtain replay` command that repeats a recorded request from a terminal (not
 * `ac`: in PowerShell that is the built-in alias of Add-Content). */
export function cliCommand(frameId: number, target: ReplayTarget): string {
  return target === 'sandbox'
    ? `aircurtain replay ${frameId} --sandbox`
    : `aircurtain replay ${frameId}`;
}
