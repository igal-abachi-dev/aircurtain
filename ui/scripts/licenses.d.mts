// Types for licenses.mjs (imported by vite.config.ts).
import type { Plugin } from 'vite';

/** The notices file written next to the bundle. */
export const NOTICES_FILE: string;

/** The notices for these packages (keyed by name@version), sorted by name. */
export function notices(
  packages: Map<
    string,
    { dir: string; pkg: Record<string, unknown> & { name: string; version: string } }
  >,
): string;

/** The build plugin that writes THIRD-PARTY-NOTICES-UI.txt into the bundle. */
export function uiLicenses(): Plugin;
