import { screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { sampleData } from "../fake/data";

describe("ConnectionsNotice", () => {
  it("links an owner to a connection whose token expires soon", async () => {
    renderAt("/w/acme");

    const link = await screen.findByRole("link", { name: "Open Forge connections" });

    expect(link.closest("p")).toHaveTextContent("Tokens expiring soon: corp-gitlab.");
    expect(link).toHaveAttribute("href", "/w/acme/connections");
  });

  it("names a connection that no longer serves", async () => {
    const data = sampleData();
    for (const connection of Object.values(data.forgeConnections).flat()) {
      connection.unusableReason = "refused";
    }
    renderAt("/w/acme", data);

    expect(await screen.findByRole("status")).toHaveTextContent(
      "Unusable forge connections: github, corp-gitlab.",
    );
  });

  it("stays out of a member's board", async () => {
    const data = sampleData();
    for (const workspace of data.workspaces) workspace.role = "member";
    renderAt("/w/acme", data);

    await screen.findByText("Webhook delivery table");

    expect(screen.queryByText(/forge connections/i)).not.toBeInTheDocument();
  });
});
