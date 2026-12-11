import * as React from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { PromptInput } from "../vendor/chatcn/ui/prompt-input";

afterEach(cleanup);

function composer(value: string) {
  const send = vi.fn();
  const view = render(<PromptInput value={value} onValueChange={() => {}} onSend={send} canSend />);
  return { ...view, send, input: view.getByRole("textbox") };
}

describe.each(["  한글 확정\n원문 유지  ", "  日本語を確定\n原文を保持  "])("IME commit: %s", value => {
  it("M2 mouse candidate commit allows the very next intentional Enter", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 non-Enter commit followed by an arrow does not consume Send", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "ArrowRight" });
    fireEvent.keyUp(input, { key: "ArrowRight" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 a space used in composition does not arm an Enter suppression", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: " ", isComposing: true, keyCode: 229 });
    fireEvent.keyUp(input, { key: " " });
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 Enter used to commit never sends until that Enter is released", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(send).toHaveBeenCalledTimes(0);
    fireEvent.keyUp(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 end-before-keydown ordering still honors the native 229 commit signal", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229, isComposing: false });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(send).toHaveBeenCalledTimes(0);
    fireEvent.keyUp(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 an unrelated key clears an orphaned commit Enter", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "ArrowRight" });
    fireEvent.keyUp(input, { key: "ArrowRight" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 blur and refocus clear the old commit key without needing its keyup", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    fireEvent.compositionEnd(input);
    fireEvent.blur(input);
    fireEvent.focus(input);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 blur also clears a composition whose end event was not delivered", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.blur(input);
    fireEvent.focus(input);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });

  it("M2 a new composition has its own commit-key sequence", () => {
    const { input, send } = composer(value);
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    fireEvent.compositionEnd(input);
    fireEvent.compositionStart(input);
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).toHaveBeenCalledExactlyOnceWith(value);
  });
});

it.each(["shiftKey", "altKey", "ctrlKey", "metaKey"])("M2 %s+Enter remains an editing chord", modifier => {
  const { input, send } = composer("原文 한글");
  fireEvent.compositionStart(input);
  fireEvent.compositionEnd(input);
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Enter", [modifier]: true });
  fireEvent(input, event);
  expect(event.defaultPrevented).toBe(false);
  expect(send).toHaveBeenCalledTimes(0);
  fireEvent.keyUp(input, { key: "Enter" });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(send).toHaveBeenCalledExactlyOnceWith("原文 한글");
});

it("M2 native isComposing without a React compositionStart still blocks Send", () => {
  const { input, send } = composer("正在组合 한글");
  fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 13 });
  expect(send).toHaveBeenCalledTimes(0);
  fireEvent.compositionEnd(input);
  fireEvent.keyDown(input, { key: "Enter" });
  expect(send).toHaveBeenCalledTimes(0);
  fireEvent.keyUp(input, { key: "Enter" });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(send).toHaveBeenCalledExactlyOnceWith("正在组合 한글");
});

it("M2 repeated Enter cannot send and a deliberate Send button still works", () => {
  const { input, send, getByRole } = composer("  원문 日本語  ");
  fireEvent.compositionStart(input);
  fireEvent.compositionEnd(input);
  fireEvent.keyDown(input, { key: "Enter", repeat: true });
  expect(send).toHaveBeenCalledTimes(0);
  fireEvent.click(getByRole("button", { name: "Send" }));
  expect(send).toHaveBeenCalledExactlyOnceWith("  원문 日本語  ");
});
