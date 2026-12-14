import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { Markdown } from "./Markdown";

describe("Markdown", () => {
  it("renders a note's sections as headings over their lists", () => {
    render(<Markdown text={"## Fixes\n\n- Cart total ignores removed items\n"} />);

    expect(screen.getByRole("heading", { name: "Fixes" })).toBeInTheDocument();
    expect(screen.getByRole("listitem")).toHaveTextContent("Cart total ignores removed items");
  });

  it("links a pull request by its number", () => {
    render(<Markdown text="- Webhook retries (https://github.com/acme/api/pull/191)" />);

    expect(screen.getByRole("link", { name: "#191" })).toHaveAttribute(
      "href",
      "https://github.com/acme/api/pull/191",
    );
  });

  it("shows markup as text, never as elements", () => {
    const { container } = render(<Markdown text={'- <script>alert(1)</script><img src="x">'} />);

    expect(screen.getByRole("listitem")).toHaveTextContent(
      '<script>alert(1)</script><img src="x">',
    );
    expect(container.querySelector("script, img")).toBeNull();
  });

  it("makes no link of a javascript: url", () => {
    render(<Markdown text="- [click me](javascript:alert(1))" />);

    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.getByRole("listitem")).toHaveTextContent("click me");
  });
});
