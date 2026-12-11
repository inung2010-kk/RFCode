import * as React from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { Markdown } from "../vendor/chatcn/ui/markdown";
import { CodeBlock } from "../vendor/chatcn/ui/code-block";
import { AnsiOutput } from "../vendor/chatcn/ui/ansi-output";
import { AnsiParser, stripAnsi } from "../vendor/chatcn/lib/chatcn-ansi";
import { highlightCode, languageLabel } from "../vendor/chatcn/lib/chatcn-highlighter";
import { CopyButton } from "../vendor/chatcn/ui/copy-button";
import { Sources } from "../vendor/chatcn/ui/sources";
import { Conversation, ConversationContent } from "../vendor/chatcn/ui/conversation";
import { Message, MessageAvatar, MessageContent } from "../vendor/chatcn/ui/message";
import { PromptInput } from "../vendor/chatcn/ui/prompt-input";
import { SendButton } from "../vendor/chatcn/ui/send-button";
import { ToolCall } from "../vendor/chatcn/ui/tool-call";
import { ToolBash } from "../vendor/chatcn/ui/tool-bash";
import { ToolFileEdit } from "../vendor/chatcn/ui/tool-file-edit";
import { ToolFileRead } from "../vendor/chatcn/ui/tool-file-read";
import { ToolFileWrite } from "../vendor/chatcn/ui/tool-file-write";
import { ToolMcp } from "../vendor/chatcn/ui/tool-mcp";
import { ToolFallback } from "../vendor/chatcn/ui/tool-fallback";
import { JsonViewer } from "../vendor/chatcn/ui/json-viewer";
import { ChangedFiles } from "../vendor/chatcn/ui/changed-files";
import { DiffViewer } from "../vendor/chatcn/ui/diff-viewer";
import { Reasoning } from "../vendor/chatcn/ui/reasoning";
import { Questionnaire } from "../vendor/chatcn/ui/questionnaire";
import { ModelPicker } from "../vendor/chatcn/ui/model-picker";
import { Trace } from "../vendor/chatcn/ui/trace";
import { TraceGroup } from "../vendor/chatcn/ui/trace-group";
import { FileTree } from "../vendor/chatcn/ui/file-tree";
import { Terminal } from "../vendor/chatcn/ui/terminal";
import { Snippet } from "../vendor/chatcn/ui/snippet";
import { MessageActions } from "../vendor/chatcn/ui/message-actions";
import { ConversationDivider } from "../vendor/chatcn/ui/conversation-divider";
import { Task } from "../vendor/chatcn/ui/task";
import { AgentNotification } from "../vendor/chatcn/ui/agent-notification";
import { ToolWebSearch } from "../vendor/chatcn/ui/tool-web-search";
import { ToolWebFetch } from "../vendor/chatcn/ui/tool-web-fetch";
import { RunStatus } from "../vendor/chatcn/ui/run-status";
import { ThinkingIndicator } from "../vendor/chatcn/ui/thinking-indicator";
import { StreamingCaret } from "../vendor/chatcn/ui/streaming-caret";
import { StreamingText } from "../vendor/chatcn/ui/streaming-text";
import { ScrollToBottom } from "../vendor/chatcn/ui/scroll-to-bottom";
import { EmptyState } from "../vendor/chatcn/ui/empty-state";
import { SystemNotice } from "../vendor/chatcn/ui/system-notice";
import { MessageError } from "../vendor/chatcn/ui/message-error";
import { InlineCode } from "../vendor/chatcn/ui/inline-code";
import { ConfirmationCard } from "../vendor/chatcn/ui/confirmation-card";
import { ApprovalInbox } from "../vendor/chatcn/ui/approval-inbox";
import { SafetyNotice } from "../vendor/chatcn/ui/safety-notice";
import { ModelStatus } from "../vendor/chatcn/ui/model-status";
import { Plan } from "../vendor/chatcn/ui/plan";
import { TodoList } from "../vendor/chatcn/ui/todo-list";
import { Subagent } from "../vendor/chatcn/ui/subagent";
import { StepTimer } from "../vendor/chatcn/ui/step-timer";
import { useChatcnElapsed } from "../vendor/chatcn/hooks/use-chatcn-elapsed";
import { LiteralMatch } from "../vendor/chatcn/lib/literal-match";
import type { DisplayItem } from "../vendor/chatcn/lib/rf-contract";

const link = { handle: "opaque-link", host: "www.full.example.test", label: "Result" };
const files = Array.from({ length: 6 }, (_, i) => ({ handle: "file-" + i, pathLabel: "src/file" + i + ".rs" }));
const items: DisplayItem[] = Array.from({ length: 5 }, (_, i) => ({
  handle: "item-" + i, threadHandle: "thread", label: "Actual item " + i, status: "completed",
}));
const nothing: Array<[string, React.ReactElement]> = [
  ["message", <Message role="assistant" />], ["markdown", <Markdown />],
  ["code-block", <CodeBlock />], ["ansi-output", <AnsiOutput />],
  ["tool-call", <ToolCall />], ["tool-bash", <ToolBash />],
  ["tool-file-edit", <ToolFileEdit />], ["tool-file-read", <ToolFileRead />],
  ["tool-file-write", <ToolFileWrite />], ["tool-mcp", <ToolMcp />],
  ["tool-fallback", <ToolFallback knownItem={false} />], ["json-viewer", <JsonViewer />],
  ["changed-files", <ChangedFiles />], ["diff-viewer", <DiffViewer />],
  ["reasoning", <Reasoning />], ["questionnaire", <Questionnaire />],
  ["model-picker", <ModelPicker />], ["trace", <Trace />], ["trace-group", <TraceGroup />],
  ["file-tree", <FileTree />], ["terminal", <Terminal />], ["snippet", <Snippet />],
  ["message-actions", <MessageActions />], ["conversation-divider", <ConversationDivider />],
  ["task", <Task />], ["agent-notification", <AgentNotification />],
  ["tool-web-search", <ToolWebSearch />], ["tool-web-fetch", <ToolWebFetch />],
  ["run-status", <RunStatus />], ["thinking-indicator", <ThinkingIndicator />],
  ["streaming-caret", <StreamingCaret />], ["streaming-text", <StreamingText />],
  ["scroll-to-bottom", <ScrollToBottom onJump={() => {}} />], ["empty-state", <EmptyState />],
  ["system-notice", <SystemNotice />], ["message-error", <MessageError />], ["inline-code", <InlineCode />],
  ["confirmation-card", <ConfirmationCard />], ["approval-inbox", <ApprovalInbox />],
  ["safety-notice", <SafetyNotice />], ["model-status", <ModelStatus />],
  ["plan", <Plan />], ["todo-list", <TodoList />], ["subagent", <Subagent />],
  ["step-timer", <StepTimer />], ["sources", <Sources />],
];
beforeEach(() => {
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  vi.stubGlobal("matchMedia", vi.fn(() => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  })));
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); vi.useRealTimers(); });

describe("absent data", () => {
  it.each(nothing)("%s renders no invented card", (_name, node) => {
    const { container } = render(node);
    expect(container.innerHTML).toBe("");
  });
  it("null empty and partial provider fields preserve absence", () => {
    const { container, rerender } = render(<Reasoning summary={null} />);
    expect(container.innerHTML).toBe("");
    rerender(<Reasoning summary={[]} />); expect(container.innerHTML).toBe("");
    rerender(<Reasoning summary={[""]} />); expect(container.innerHTML).toBe("");
    rerender(<Reasoning summary={["received delta"]} />);
    expect(container.textContent).toContain("received delta");
    expect(container.querySelector("details")?.open).toBe(false);
    rerender(<ToolWebSearch query="actual query" status="completed" links={null} />);
    expect(container.textContent).toContain("actual query");
    expect(container.querySelectorAll("button, img, a").length).toBe(0);
    rerender(<ToolWebFetch action={null} link={null} />); expect(container.innerHTML).toBe("");
    rerender(<ToolWebFetch action="findInPage" link={link} />); expect(container.innerHTML).toBe("");
  });
});

describe("closed content renderers", () => {
  const attacks = [
    '<img src="https://external.invalid/a" onerror="window.bad=1">',
    '<iframe srcdoc="<script>bad()</script>"></iframe>',
    "<script>window.bad=1</script>",
    "[bad](javascript:alert(1)) [data](data:text/html,payload) [file](file:///private/invalid)",
    '<svg onload="bad()"><foreignObject>bad</foreignObject></svg>',
  ];
  it.each(attacks)("raw fixture stays escaped: %s", source => {
    const { container, rerender } = render(<Markdown text={source} />);
    expect(container.querySelector("script,iframe,img,svg,style,a,[onerror],[onload]")).toBeNull();
    rerender(<Markdown text={"nested **" + source + "**"} />);
    expect(container.querySelector("script,iframe,img,svg,a,[onerror]")).toBeNull();
    // Cut and rejoin at every streaming boundary. A partial tag never enters an HTML pipeline.
    for (let n = 1; n <= source.length; n++) {
      rerender(<Markdown text={source.slice(0, n)} />);
      expect(container.querySelector("script,iframe,img,svg,a,[onerror]")).toBeNull();
    }
    rerender(<Markdown text={"\x60\x60\x60html\n" + source + "\n\x60\x60\x60"} />);
    expect(container.querySelector("code")?.textContent).toBe(source);
    expect(container.querySelector("script,iframe,img,svg,a")).toBeNull();
  });
  it("Markdown preserves tables code and explicit broker handles without URL navigation", () => {
    const open = vi.fn();
    const { container, getByRole } = render(<Markdown text={
      "| Key | Value |\n| --- | --- |\n| a | **b** |\n\n[Result](https://ignored.invalid)\n\n![avatar](https://img.invalid)"
    } links={{ Result: link }} onOpenLink={open} />);
    expect(container.querySelectorAll("th").length).toBe(2);
    expect(container.querySelector("td strong")?.textContent).toBe("b");
    expect(container.querySelector("img,a")).toBeNull();
    expect(open).toHaveBeenCalledTimes(0);
    fireEvent.click(getByRole("button", { name: "Result (www.full.example.test)" }));
    expect(open).toHaveBeenCalledExactlyOnceWith("opaque-link");
  });
  it("Markdown never resolves inherited map keys as links", () => {
    const open = vi.fn();
    const { container } = render(<Markdown text="[toString](https://ignored.invalid)" links={{}} onOpenLink={open} />);
    expect(container.querySelector("button,a")).toBeNull();
    expect(open).toHaveBeenCalledTimes(0);
  });
  it("large Markdown falls back to lossless plain text without parsing a hostile bracket stream", () => {
    const text = "[".repeat(40000) + '<img onerror="bad()">';
    const { container } = render(<Markdown text={text} />);
    expect(container.querySelector("pre")?.textContent).toBe(text);
    expect(container.textContent).toContain("Formatting stops here:");
    expect(container.querySelector("img,script,iframe")).toBeNull();
  });
  it("inline Markdown bounds repeated openers and preserves the supplied text", () => {
    const text = "[".repeat(100) + " **literal fallback**";
    const { container } = render(<Markdown text={text} />);
    expect(container.textContent).toBe(text);
    expect(container.querySelector("strong,button,a")).toBeNull();
  });
  it("CodeBlock uses literal React text and unsupported grammar is plain text", () => {
    const text = '<script>test()</script>\n<iframe srcdoc="bad">';
    const { container } = render(<CodeBlock code={text} language="not-a-grammar" />);
    expect(container.querySelector("code")?.textContent).toBe(text);
    expect(container.querySelector("script,iframe")).toBeNull();
    expect(languageLabel("not-a-grammar")).toBeUndefined();
    expect(languageLabel("rust")).toBe("rust");
    expect(highlightCode(text).flat().map(t => t.content).join("\n")).toBe(text);
  });
  it("OSC8 OSC52 and split ANSI payloads cannot create href or copy a control payload", () => {
    const text = "\x1b]8;;https://unsafe.invalid\x07link\x1b]8;;\x07\x1b]52;c;PRIVATE\x07\x1b[31mred\x1b[0m";
    expect(stripAnsi(text)).toBe("linkred");
    for (let n = 0; n < text.length; n++) {
      const parser = new AnsiParser(); parser.push(text.slice(0, n)); parser.push(text.slice(n));
      expect(parser.toPlainText()).toBe("linkred");
      expect(parser.lines.flat().some(span => Object.hasOwn(span.style, "href"))).toBe(false);
    }
    const { container } = render(<AnsiOutput text={text} />);
    expect(container.querySelector("a,[href],[style]")).toBeNull();
    expect(container.querySelector("pre")?.textContent).toBe("linkred");
    expect(container.querySelector(".rf-ansi-red")?.textContent).toBe("red");
  });
  it("Sources preserves full host and invokes broker only on a click", () => {
    const open = vi.fn();
    const { container, getByRole } = render(<Sources links={[link]} onOpenLink={open} />);
    expect(container.textContent).toContain("www.full.example.test");
    expect(container.querySelector("a,img,[href]")).toBeNull();
    expect(open).toHaveBeenCalledTimes(0);
    fireEvent.mouseEnter(getByRole("button")); expect(open).toHaveBeenCalledTimes(0);
    fireEvent.click(getByRole("button")); expect(open).toHaveBeenCalledExactlyOnceWith(link.handle);
  });
});

describe("read-only display actions", () => {
  it.each([
    ["running", "Running"], ["completed", "Done"], ["failed", "Failed"],
    ["stopped", "Stopped"], ["waiting", "Waiting for your approval"], ["declined", "Declined"],
  ] as const)("RunStatus maps actual %s to %s", (status, label) => {
    const { container } = render(<RunStatus status={status} />);
    expect(container.textContent).toBe(label);
  });
  it("Questionnaire is a preview and can only enter native review", () => {
    const review = vi.fn();
    const { container, getByRole } = render(<Questionnaire questions={[
      { handle: "q", prompt: "Actual question", choices: ["B", "A"] },
    ]} onReview={review} />);
    expect(container.querySelector("input,select,textarea,form")).toBeNull();
    expect([...container.querySelectorAll("li")].map(n => n.textContent)).toEqual(["B", "A"]);
    fireEvent.keyDown(container, { key: "Enter" }); expect(review).toHaveBeenCalledTimes(0);
    fireEvent.click(getByRole("button", { name: "Review…" })); expect(review).toHaveBeenCalledTimes(1);
  });
  it("ConfirmationCard and ApprovalInbox expose Review only, preserve choices", () => {
    const review = vi.fn();
    const preview = { handle: "r", title: "Actual request", offeredChoices: ["No", "Session", "Once"] };
    const { container, getByRole, rerender } = render(<ConfirmationCard preview={preview} onReview={review} />);
    expect([...container.querySelectorAll("li")].map(n => n.textContent)).toEqual(preview.offeredChoices);
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Review…"]);
    fireEvent.click(getByRole("button")); expect(review).toHaveBeenCalledExactlyOnceWith("r");
    rerender(<ApprovalInbox requests={[preview]} onReview={review} />);
    expect(container.querySelectorAll('[data-slot="confirmation-card"]').length).toBe(1);
    expect(container.querySelector("input,form")).toBeNull();
  });
  it("tool headers and bash are display-only and never invent exit status", () => {
    const { container, rerender } = render(<ToolCall title="Actual tool" status="running" text="safe" />);
    expect(container.textContent).toContain("Running");
    expect(container.querySelector("button,input,form")).toBeNull();
    rerender(<ToolBash command="actual command" output="actual output" status="completed" />);
    expect(container.textContent).toContain("actual command");
    expect(container.textContent).not.toContain("exit 0");
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Copy"]);
    rerender(<ToolBash command="actual command" exitCode={7} />);
    expect(container.textContent).toContain("exit 7");
  });
  it("file-read requires verified read provenance and file-edit/write select no OS file", () => {
    const select = vi.fn();
    const { container, rerender, getByRole } = render(<ToolFileRead pathLabel="src/a.rs" code="actual" />);
    expect(container.innerHTML).toBe("");
    rerender(<ToolFileRead source="commandActions.read" pathLabel="src/a.rs" code="actual" />);
    expect(container.textContent).toContain("Read · src/a.rs");
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Copy code"]);
    rerender(<ToolFileEdit files={files.slice(0, 1)} onSelectFile={select} />);
    fireEvent.click(getByRole("button", { name: files[0]!.pathLabel }));
    expect(select).toHaveBeenCalledExactlyOnceWith("file-0");
    rerender(<ToolFileWrite pathLabel="src/b.rs" text="<tag>" />);
    expect(container.querySelector("code")?.textContent).toBe("<tag>");
    expect(container.querySelector("input,textarea,form,tag")).toBeNull();
  });
  it("MCP nullable result hides body and JSON distinguishes actual null from absence", () => {
    const { container, rerender } = render(<ToolMcp server="actual" tool="actual" status="completed" result={null} />);
    expect(container.querySelector("details")).toBeNull();
    expect(container.textContent).not.toContain("success");
    rerender(<ToolMcp server="s" tool="t" arguments={null} result={{ value: "<script>literal</script>" }} />);
    expect(container.querySelectorAll("details").length).toBe(2);
    expect(container.textContent).toContain("null");
    expect(container.querySelector('script,input:not([type="search"]),form')).toBeNull();
    expect(container.querySelectorAll("details[open]").length).toBe(0);
    rerender(<JsonViewer value={null} />);
    expect(container.querySelector("pre")?.textContent).toBe("null");
    rerender(<JsonViewer value={undefined} />); expect(container.innerHTML).toBe("");
  });
  it("ToolFallback refuses unknown wire payload instead of rendering a fake success", () => {
    const { container, rerender } = render(<ToolFallback knownItem={false} label="attacker label" text="raw" />);
    expect(container.innerHTML).toBe("");
    rerender(<ToolFallback knownItem label="known projected kind" status="failed" text="safe" />);
    expect(container.textContent).toContain("known projected kind");
    expect(container.querySelector("button")).toBeNull();
  });
  it("DiffViewer never connects review keys or action controls", () => {
    const { container } = render(<DiffViewer diff={"-old\n+new\n<script>text</script>"} review={false} />);
    expect(container.querySelector('[data-review="false"]')).not.toBeNull();
    for (const key of ["a", "r", "u", "A", "R", "U"]) fireEvent.keyDown(container, { key });
    expect(container.querySelector("button,input,script")).toBeNull();
    expect(container.querySelector(".rf-diff-added")?.textContent).toContain("+new");
    expect(container.querySelector(".rf-diff-removed")?.textContent).toBe("-old");
  });
  it("file tree uses supplied file changes only with flat protected/deep fallback", () => {
    const select = vi.fn();
    const { container, rerender, getAllByRole } = render(<FileTree files={files} onSelectFile={select} />);
    expect(container.querySelector('[data-slot="file-tree"]')).not.toBeNull();
    fireEvent.click(getAllByRole("button")[0]!); expect(select).toHaveBeenCalledExactlyOnceWith("file-0");
    rerender(<FileTree files={files.slice(0, 5)} />);
    expect(container.querySelector('[data-slot="file-tree"]')).toBeNull();
    expect(container.querySelector('[data-slot="changed-files"]')).not.toBeNull();
    rerender(<FileTree files={files.map(f => ({ ...f, pathLabel: "[outside project] " + f.pathLabel }))} />);
    expect(container.querySelector('[data-slot="file-tree"]')).toBeNull();
    rerender(<FileTree files={files.map(f => ({ ...f, pathLabel: "a/".repeat(40) + f.pathLabel }))} />);
    expect(container.querySelector('[data-slot="file-tree"]')).toBeNull();
  });
  it("TraceGroup never collapses approvals errors mixed threads or noncontiguous items", () => {
    const { container, rerender } = render(<TraceGroup items={items} label="Provided group" contiguous />);
    expect(container.querySelector("details")?.open).toBe(false);
    for (const replacement of [
      { ...items[2]!, approval: true }, { ...items[2]!, error: true },
      { ...items[2]!, threadHandle: "other" }, { ...items[2]!, status: "waiting" as const },
      { ...items[2]!, status: "failed" as const },
      { ...items[2]!, status: "declined" as const },
    ]) {
      rerender(<TraceGroup items={items.map((n, i) => i === 2 ? replacement : n)} label="Provided group" contiguous />);
      expect(container.querySelector("details")).toBeNull();
      expect(container.textContent).toContain("Actual item 2");
    }
    rerender(<TraceGroup items={items} label="Provided group" />);
    expect(container.querySelector("details")).toBeNull();
    rerender(<Trace items={items} />); expect(container.querySelectorAll("li").length).toBe(5);
  });
  it("Terminal mounts one viewer with no command input history or clock", () => {
    const { container } = render(<Terminal text="actual output" />);
    expect(container.querySelectorAll('[data-slot="ansi-output"]').length).toBe(1);
    expect(container.querySelector('input:not([type="search"]),textarea,form')).toBeNull();
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Follow output", "Copy"]);
  });
  it("Terminal Find and Follow remain display-only and preserve detachment after hidden output", () => {
    const { container, getByRole, rerender } = render(<Terminal text="one two one" />);
    fireEvent.change(getByRole("searchbox", { name: "Find output" }), { target: { value: "one" } });
    expect(container.querySelectorAll("mark").length).toBe(2);
    expect(container.querySelector("pre")?.textContent).toBe("one two one");
    const output = container.querySelector("pre")!;
    Object.defineProperties(output, { scrollHeight: { configurable: true, value: 1000 }, clientHeight: { configurable: true, value: 200 } });
    output.scrollTop = 100; fireEvent.scroll(output);
    rerender(<Terminal text="one two one new" visible={false} />);
    rerender(<Terminal text="one two one new" visible />);
    expect(output.scrollTop).toBe(100);
    fireEvent.click(getByRole("button", { name: "Follow output" }));
    expect(output.scrollTop).toBe(1000);
  });
  it("JSON literal search never edits or hides supplied data", () => {
    const { container, getByRole } = render(<JsonViewer value={{ actual: "<img>" }} />);
    const original = container.querySelector("pre")!.textContent;
    fireEvent.change(getByRole("searchbox", { hidden: true }), { target: { value: "<img>" } });
    expect(container.querySelector("mark")?.textContent).toBe("<img>");
    expect(container.querySelector("pre")?.textContent).toBe(original);
    expect(container.querySelector("img,form,textarea")).toBeNull();
  });
  it("literal display search bounds markup while retaining every supplied character", () => {
    const text = "a".repeat(10000);
    const { container } = render(<LiteralMatch text={text} query="a" />);
    expect(container.querySelectorAll("mark").length).toBe(200);
    expect(container.textContent).toBe(text);
  });
  it("Snippet has one fixed Copy and no persistent storage or tab state", () => {
    const get = vi.spyOn(Storage.prototype, "getItem"), set = vi.spyOn(Storage.prototype, "setItem");
    const listen = vi.spyOn(window, "addEventListener");
    const { container } = render(<Snippet showLoginGuidance />);
    expect(container.querySelector("code")?.textContent).toBe("codex login");
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Copy"]);
    expect(get).toHaveBeenCalledTimes(0); expect(set).toHaveBeenCalledTimes(0);
    expect(listen.mock.calls.some(([event]) => event === "storage")).toBe(false);
  });
  it("MessageActions only copies safe supplied content", () => {
    const { container } = render(<MessageActions text="actual safe message" />);
    expect([...container.querySelectorAll("button")].map(n => n.textContent)).toEqual(["Copy"]);
  });
  it("AgentNotification has no global keydown timeout or OS notification behavior", () => {
    vi.useFakeTimers();
    const listen = vi.spyOn(document, "addEventListener"), navigate = vi.fn(), dismiss = vi.fn();
    const list = [{ handle: "n", conversationHandle: "conversation", label: "actual", pending: true }];
    const { container, getByRole, rerender } = render(<AgentNotification items={list} onNavigate={navigate} onDismiss={dismiss} />);
    expect(listen.mock.calls.some(([event]) => event === "keydown")).toBe(false);
    fireEvent.keyDown(document, { key: "Enter" });
    act(() => { vi.advanceTimersByTime(120000); });
    expect(navigate).toHaveBeenCalledTimes(0); expect(dismiss).toHaveBeenCalledTimes(0);
    expect(container.textContent).toContain("Waiting for your approval");
    fireEvent.click(getByRole("button", { name: "Review…" }));
    expect(navigate).toHaveBeenCalledExactlyOnceWith("conversation");
    rerender(<AgentNotification items={list.map(n => ({ ...n, pending: false }))} />);
    expect(container.textContent).not.toContain("Waiting for your approval");
  });
  it("web cards do not normalize opaque results or invent a web fetch", () => {
    const open = vi.fn();
    const { container, getByRole, rerender } = render(<ToolWebSearch query="actual" status="completed" links={[link]} onOpenLink={open} />);
    expect(container.querySelector("a,img")).toBeNull();
    fireEvent.click(getByRole("button")); expect(open).toHaveBeenCalledExactlyOnceWith(link.handle);
    rerender(<ToolWebFetch action="openPage" link={link} onOpenLink={open} />);
    expect(container.textContent).toContain("openPage");
    expect(container.textContent).not.toMatch(/200|page title|excerpt/i);
  });
  it("ConversationDivider Task Subagent and Plan reflect only supplied fields", () => {
    const { container, rerender } = render(<ConversationDivider turnBoundary />);
    expect(container.querySelector('[role="separator"]')?.textContent).toBe("");
    rerender(<Task childHandle="actual-child" status="running" />);
    expect(container.textContent).toBe("Running");
    rerender(<Subagent childHandle="actual-child" message="actual message" />);
    expect(container.textContent).toBe("actual message");
    rerender(<TodoList steps={[{ handle: "s", text: "Actual step", status: "pending" }]} />);
    expect(container.textContent).toContain("Actual step");
    expect(container.querySelector("input,button")).toBeNull();
    rerender(<Plan steps={[{ handle: "s", text: "Actual step" }]} />);
    expect(container.textContent).toBe("Actual step");
  });
  it("statuses notices errors and timing never infer missing values", () => {
    const { container, rerender } = render(<RunStatus status={"unknown" as "running"} />);
    expect(container.innerHTML).toBe("");
    rerender(<StepTimer durationLabel="Actual observed duration" />);
    expect(container.textContent).toBe("Actual observed duration");
    expect(useChatcnElapsed({ running: true })).toEqual({ ms: undefined });
    expect(useChatcnElapsed({ durationMs: 123 })).toEqual({ ms: 123 });
    rerender(<SystemNotice text="Actual notice" />); expect(container.textContent).toBe("Actual notice");
    rerender(<MessageError text="Actual error" />);
    expect(container.textContent).toContain("Actual error"); expect(container.querySelector("button")).toBeNull();
    rerender(<ModelStatus label="Actual connection state" />); expect(container.textContent).toBe("Actual connection state");
    rerender(<SafetyNotice text="Actual safety state" />); expect(container.textContent).toBe("Actual safety state");
  });
});

describe("gestures and renderer lifetime", () => {
  it("copy success failure and late completion respect explicit safe text and lifetime", async () => {
    const onCopy = vi.fn().mockResolvedValue(undefined);
    const { getByRole, rerender } = render(<CopyButton value="safe text" onCopy={onCopy} />);
    await act(async () => { fireEvent.click(getByRole("button")); });
    expect(onCopy).toHaveBeenCalledExactlyOnceWith("safe text");
    expect(getByRole("button").textContent).toBe("Copied");
    rerender(<CopyButton value="new" onCopy={vi.fn().mockRejectedValue(new Error("unavailable"))} />);
    await act(async () => { fireEvent.click(getByRole("button")); });
    expect(getByRole("button").textContent).toBe("Copy failed");
    let finish!: () => void;
    const delayed = () => new Promise<void>(resolve => { finish = resolve; });
    rerender(<CopyButton value="old" onCopy={delayed} />);
    fireEvent.click(getByRole("button"));
    rerender(<CopyButton value="current" onCopy={onCopy} />);
    await act(async () => { finish(); });
    expect(getByRole("button").textContent).toBe("Copy");
  });
  it("PromptInput preserves pasted text and IME 229 repeat Enter never sends", () => {
    const send = vi.fn(), change = vi.fn(), stop = vi.fn();
    const raw = "  원문\n두 번째 줄\n";
    const { getByRole, rerender } = render(<PromptInput value={raw} onValueChange={change} onSend={send} onStop={stop} canSend />);
    const input = getByRole("textbox");
    fireEvent.compositionStart(input); fireEvent.keyDown(input, { key: "Enter", keyCode: 229, isComposing: true });
    fireEvent.compositionEnd(input); fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledTimes(0);
    fireEvent.keyUp(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", repeat: true });
    expect(send).toHaveBeenCalledTimes(0);
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true }); expect(send).toHaveBeenCalledTimes(0);
    fireEvent.keyDown(input, { key: "Enter" }); expect(send).toHaveBeenCalledExactlyOnceWith(raw);
    rerender(<PromptInput value={raw} onValueChange={change} onSend={send} onStop={stop} canSend={false} running />);
    expect(getByRole("button", { name: "Stop" }).hasAttribute("disabled")).toBe(false);
    fireEvent.click(getByRole("button", { name: "Stop" })); expect(stop).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "Escape" }); expect(stop).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "Enter" }); expect(send).toHaveBeenCalledTimes(1);
  });
  it("PromptInput rejects file drop collection and disabled Send", () => {
    const send = vi.fn(), change = vi.fn();
    const { container, getByRole } = render(<PromptInput value="draft" onValueChange={change} onSend={send} canSend={false} />);
    fireEvent.keyDown(getByRole("textbox"), { key: "Enter" });
    fireEvent.click(getByRole("button")); expect(send).toHaveBeenCalledTimes(0);
    expect(container.querySelector('input[type="file"]')).toBeNull();
    const drop = new Event("drop", { bubbles: true, cancelable: true });
    getByRole("textbox").dispatchEvent(drop);
    expect(drop.defaultPrevented).toBe(true);
    expect(change).toHaveBeenCalledTimes(0);
  });
  it("SendButton preserves Stop availability when ordinary Send is disabled", () => {
    const stop = vi.fn();
    const { getByRole, rerender } = render(<SendButton canSend={false} running onStop={stop} />);
    fireEvent.click(getByRole("button")); expect(stop).toHaveBeenCalledTimes(1);
    rerender(<SendButton canSend={false} onSend={vi.fn()} />);
    expect(getByRole("button").hasAttribute("disabled")).toBe(true);
  });
  it("conversation follows actual revisions until user scrolls up, including hide return", () => {
    const { getByRole, rerender } = render(<Conversation revision={1}><ConversationContent>received</ConversationContent></Conversation>);
    const log = getByRole("log");
    expect(log.getAttribute("aria-live")).toBe("off");
    expect(log.textContent).toBe("received");
    Object.defineProperties(log, { scrollHeight: { configurable: true, value: 1000 }, clientHeight: { configurable: true, value: 200 } });
    rerender(<Conversation revision={2}>new event</Conversation>);
    expect(log.scrollTop).toBe(1000);
    log.scrollTop = 100; fireEvent.scroll(log);
    rerender(<Conversation revision={3} visible={false}>hidden event</Conversation>);
    rerender(<Conversation revision={4} visible>visible event</Conversation>);
    expect(log.scrollTop).toBe(100);
  });
  it("motion stops in idle hidden blurred reduced-motion completed and cleans listeners", () => {
    const addDocument = vi.spyOn(document, "addEventListener"), removeDocument = vi.spyOn(document, "removeEventListener");
    const addWindow = vi.spyOn(window, "addEventListener"), removeWindow = vi.spyOn(window, "removeEventListener");
    const { container, rerender, unmount } = render(<ThinkingIndicator active visible />);
    expect(container.querySelector('[data-motion="running"]')).not.toBeNull();
    vi.mocked(document.hasFocus).mockReturnValue(false);
    act(() => window.dispatchEvent(new Event("blur")));
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    vi.mocked(document.hasFocus).mockReturnValue(true);
    act(() => window.dispatchEvent(new Event("focus")));
    expect(container.querySelector('[data-motion="running"]')).not.toBeNull();
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    rerender(<ThinkingIndicator active visible={false} />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    rerender(<ThinkingIndicator active reducedMotion />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    rerender(<ThinkingIndicator active={false} />); expect(container.innerHTML).toBe("");
    rerender(<StreamingCaret active visible={false} />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    rerender(<StreamingCaret active reducedMotion />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    unmount();
    expect(addDocument.mock.calls.filter(([t]) => t === "visibilitychange").length)
      .toBe(removeDocument.mock.calls.filter(([t]) => t === "visibilitychange").length);
    for (const event of ["blur", "focus"]) expect(addWindow.mock.calls.filter(([t]) => t === event).length)
      .toBe(removeWindow.mock.calls.filter(([t]) => t === event).length);
  });
  it("all mounted representative components allocate zero timer and rAF work", () => {
    const timeout = vi.spyOn(window, "setTimeout"), interval = vi.spyOn(window, "setInterval");
    const frame = vi.spyOn(window, "requestAnimationFrame");
    render(<><ThinkingIndicator active /><StreamingCaret active /><ToolCall title="actual" status="running" />
      <Task childHandle="child" status="running" /><Reasoning summary={["actual"]} />
      <Terminal text="actual" /><JsonViewer value={{ a: 1 }} /><Snippet showLoginGuidance />
      <AgentNotification items={[{ handle: "a", conversationHandle: "c", label: "actual", pending: true }]} /></>);
    expect(timeout).toHaveBeenCalledTimes(0); expect(interval).toHaveBeenCalledTimes(0);
    expect(frame).toHaveBeenCalledTimes(0);
  });
  it("reduced motion independently stops an otherwise visible focused live renderer", () => {
    const { container, rerender, unmount } = render(<ThinkingIndicator active visible reducedMotion />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    rerender(<ThinkingIndicator active visible reducedMotion={false} />);
    expect(container.querySelector('[data-motion="running"]')).not.toBeNull();
    rerender(<StreamingCaret active visible reducedMotion />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    unmount();
  });
  it("system reduced-motion changes use events and release their listener", () => {
    let reduced = true;
    const listeners = new Set<() => void>();
    vi.stubGlobal("matchMedia", vi.fn(() => ({
      get matches() { return reduced; },
      addEventListener: (_event: string, callback: () => void) => { listeners.add(callback); },
      removeEventListener: (_event: string, callback: () => void) => { listeners.delete(callback); },
    })));
    const { container, unmount } = render(<ThinkingIndicator active visible />);
    expect(container.querySelector('[data-motion="running"]')).toBeNull();
    reduced = false;
    act(() => { listeners.forEach(callback => callback()); });
    expect(container.querySelector('[data-motion="running"]')).not.toBeNull();
    unmount();
    expect(listeners.size).toBe(0);
  });
  it("display primitives and empty screen use explicit labels and gestures only", () => {
    const jump = vi.fn(), open = vi.fn();
    const { container, rerender, getByRole } = render(<Message role="assistant"><MessageContent>Actual message</MessageContent><MessageAvatar label="Codex" /></Message>);
    expect(container.textContent).toContain("Actual message");
    expect(container.querySelector("img")).toBeNull(); expect(getByRole("img").getAttribute("aria-label")).toBe("Codex");
    rerender(<StreamingText text="<tag>safe</tag>" />); expect(container.querySelector("tag")).toBeNull();
    rerender(<InlineCode text="actual code" />); expect(container.textContent).toBe("actual code");
    rerender(<ScrollToBottom detached onJump={jump} />);
    fireEvent.click(getByRole("button")); expect(jump).toHaveBeenCalledTimes(1);
    rerender(<EmptyState title="Open a folder to start." onOpenFolder={open} />);
    fireEvent.click(getByRole("button", { name: "Open Folder…" })); expect(open).toHaveBeenCalledTimes(1);
    expect(container.querySelector("input,form")).toBeNull();
  });
});

