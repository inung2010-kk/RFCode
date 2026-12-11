import * as React from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { Markdown } from "../vendor/chatcn/ui/markdown";

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe.each(["```", "````", "~~~", "~~~~"])("M3 fenced block %s", opener => {
  it("preserves prefix-looking lines, shorter markers and the other marker in the body", () => {
    const other = opener[0] === "`" ? "~" : "`";
    const body = ["first", opener + "not-a-close", opener + "  text", opener + "\ttext",
      opener.slice(1), other.repeat(opener.length + 1), "last"].join("\n");
    const source = opener + "text\n" + body + "\n\t" + opener + opener[0] + " \t\nafter";
    const { container } = render(<Markdown text={source} />);
    expect(container.querySelectorAll("pre code")).toHaveLength(1);
    expect(container.querySelector("pre code")?.textContent).toBe(body);
    expect(container.querySelector("p")?.textContent).toBe("after");
  });

  it("an unterminated stream retains a marker followed by non-whitespace", () => {
    const body = "first\n" + opener + "not-a-close\nlast\n";
    const { container } = render(<Markdown text={opener + "text\n" + body} />);
    expect(container.querySelector("pre code")?.textContent).toBe(body);
  });

  it("only horizontal trailing whitespace closes the block", () => {
    const body = "first\n" + opener + "\v\n" + opener + "\u00a0\nlast";
    const { container } = render(<Markdown text={opener + "text\n" + body + "\n" + opener + "\t  \nafter"} />);
    expect(container.querySelector("pre code")?.textContent).toBe(body);
    expect(container.querySelector("p")?.textContent).toBe("after");
  });
});

it.each(["`", "``", "```n", "```not-a-close", "~~~~"])("M3 a partial closing candidate stays literal: %s", partial => {
  const body = "first\n" + partial;
  const { container } = render(<Markdown text={"```text\n" + body} />);
  expect(container.querySelector("pre code")?.textContent).toBe(body);
});

it("M3 streaming a trailing character restores the full literal code body", () => {
  const { container, rerender } = render(<Markdown text={"```text\nfirst\n```"} />);
  expect(container.querySelector("pre code")?.textContent).toBe("first");
  for (const tail of ["n", "no", "not-a-close\nlast"]) {
    rerender(<Markdown text={"```text\nfirst\n```" + tail} />);
    expect(container.querySelector("pre code")?.textContent).toBe("first\n```" + tail);
  }
});

it("M3 code Copy receives the exact retained body including misleading fence prefixes", async () => {
  const body = "  first\n```not-a-close\n~~~\nlast  ";
  const { container, getByRole } = render(<Markdown text={"```text\n" + body + "\n````"} />);
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  await act(async () => { fireEvent.click(getByRole("button", { name: "Copy code" })); });
  expect(container.querySelector("code")?.textContent).toBe(body);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(body);
});

it("M3 CRLF line endings do not turn a genuine closing fence into code", () => {
  const body = "first\r\n```not-a-close\r\nlast\r";
  const { container } = render(<Markdown text={"```text\r\n" + body + "\n````\t \r\nafter"} />);
  expect(container.querySelector("pre code")?.textContent).toBe(body);
  expect(container.querySelector("p")?.textContent).toBe("after");
});
