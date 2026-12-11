// RF-owned class helper. No additional runtime dependency.
export function cn(...values: Array<string | false | null | undefined>) {
  return values.filter(Boolean).join(" ");
}

