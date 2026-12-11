// Canonical u64 decimal strings. Never round-trip through Number (FORGE UI contract v1).
const U64_MAX = (1n << 64n) - 1n;

export function isDecimal(value: unknown): value is string {
  if (typeof value !== "string" || !/^(0|[1-9][0-9]*)$/.test(value)) return false;
  return BigInt(value) <= U64_MAX;
}

export function decimalNext(value: string): string | null {
  const next = BigInt(value) + 1n;
  return next > U64_MAX ? null : next.toString();
}

export function decimalCompare(a: string, b: string): number {
  const x = BigInt(a);
  const y = BigInt(b);
  return x < y ? -1 : x > y ? 1 : 0;
}
