import type { Plugin } from 'vite';

export type RfProBoundary =
  | Readonly<{ entry: string; private: false }>
  | Readonly<{ entry: string; private: true; root: string }>;
export function rfProBoundary(options: {
  checkoutRoot: string;
  uiRoot: string;
  env?: Readonly<Record<string, string | undefined>>;
  licensed?: boolean;
}): RfProBoundary;
export function rfProGuard(boundary: RfProBoundary, checkoutRoot: string): Plugin;
