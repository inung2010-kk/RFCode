// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { AnsiOutput, type AnsiOutputProps } from "./ansi-output";
import * as React from "react";
/** One output viewer, no terminal input/history/command or separate copied output buffer. */
export interface TerminalProps extends Omit<AnsiOutputProps, "query"> { visible?: boolean }
export function Terminal(props: TerminalProps) {
  const [query, setQuery] = React.useState("");
  const [follow, setFollow] = React.useState(true);
  const container = React.useRef<HTMLElement>(null);
  function latest() {
    const viewport = container.current?.querySelector("pre");
    if (viewport) viewport.scrollTop = viewport.scrollHeight;
  }
  React.useLayoutEffect(() => {
    if (follow && props.visible !== false && document.visibilityState === "visible") latest();
  }, [props.text, props.visible, follow]);
  return props.text == null || props.text === "" ? null :
    <section ref={container} data-slot="terminal" onScrollCapture={event => {
      const target = event.target;
      if (target instanceof HTMLElement && target.tagName === "PRE")
        setFollow(target.scrollHeight - target.scrollTop - target.clientHeight <= 8);
    }}>
      <input type="search" aria-label="Find output" maxLength={256}
        value={query} onChange={event => setQuery(event.currentTarget.value.slice(0, 256))} />
      <button type="button" className="rf-button" aria-pressed={follow}
        onClick={() => { setFollow(true); latest(); }}>Follow output</button>
      <AnsiOutput text={props.text} label={props.label} query={query} />
    </section>;
}

