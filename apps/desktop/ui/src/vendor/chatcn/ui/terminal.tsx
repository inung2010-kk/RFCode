// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { AnsiOutput, type AnsiOutputProps } from "./ansi-output";
/** One output viewer, no terminal input/history/command or separate copied output buffer. */
export interface TerminalProps extends AnsiOutputProps {}
export function Terminal(props: TerminalProps) {
  return props.text == null || props.text === "" ? null :
    <section data-slot="terminal"><AnsiOutput {...props} /></section>;
}

