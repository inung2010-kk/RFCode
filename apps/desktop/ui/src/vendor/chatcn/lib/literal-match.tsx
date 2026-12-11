// RF-owned literal display search. Bounded markup, no regex, HTML or execution path.
import type { ReactNode } from "react";
export function LiteralMatch({ text, query = "" }: { text: string; query?: string }) {
  if (!query) return <>{text}</>;
  const parts: ReactNode[] = [];
  let cursor = 0;
  for (let count = 0; count < 200; count++) {
    const found = text.indexOf(query, cursor);
    if (found < 0) break;
    parts.push(text.slice(cursor, found));
    parts.push(<mark key={found} className="rf-match">{text.slice(found, found + query.length)}</mark>);
    cursor = found + query.length;
  }
  parts.push(text.slice(cursor));
  return <>{parts}</>;
}
