import type { Plugin } from 'vite';

export const FORBIDDEN_IN_DIST: readonly string[];
export function debugLeaks(files: ReadonlyArray<{ name: string; text: string }>): string[];
export function noDebugOutput(): Plugin;
