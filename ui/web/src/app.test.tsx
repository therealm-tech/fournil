import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../test/render";

describe("App", () => {
  it("keeps the project in the navigation's links", async () => {
    renderAt("/runs?project=shop");

    const history = await screen.findByRole("link", { name: "History" });

    expect(history).toHaveAttribute("href", "/history?project=shop");
  });

  it("says when an address leads nowhere", async () => {
    renderAt("/nowhere");

    expect(await screen.findByRole("heading", { name: "Not found" })).toBeInTheDocument();
  });
});
