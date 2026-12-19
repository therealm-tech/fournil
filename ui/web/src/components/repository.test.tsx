import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { ACME, type FakeData, runId, sampleData } from "../fake/data";

/** The sample data, plus a repository acme holds on the GitLab forge with the same path as acme/web. */
function withTwinOnGitLab(): FakeData {
  const data = sampleData();
  data.repositories.push({
    id: "gitlab:acme/web",
    forgeId: "gitlab",
    path: "acme/web",
    url: "https://gitlab.example.com/acme/web",
    projectName: "shop",
    concurrency: 1,
    activeRuns: 0,
    autoMerge: true,
    autoRelease: false,
  });
  data.holders["gitlab:acme/web"] = ACME;
  return data;
}

describe("RepositoryName", () => {
  it("tells apart two repositories of the same path on two forges", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme", withTwinOnGitLab());
    await screen.findByText("Webhook delivery table");

    await user.click(screen.getByRole("combobox", { name: "Repositories" }));

    expect(screen.getByRole("checkbox", { name: "acme/web github" })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "acme/web gitlab" })).toBeInTheDocument();
  });

  it("finds a repository in the picker by its forge", async () => {
    const user = userEvent.setup();
    renderAt("/w/acme", withTwinOnGitLab());
    await screen.findByText("Webhook delivery table");

    await user.type(screen.getByRole("combobox", { name: "Repositories" }), "gitlab");

    expect(screen.getAllByRole("checkbox").map((box) => box.closest("label")?.textContent)).toEqual(
      ["acme/web gitlab"],
    );
  });

  it("names the forge's type and address on hover", async () => {
    renderAt(`/w/acme/runs/${runId("7f3a2c")}`);

    const forge = await screen.findByTitle("GitHub · https://github.com");

    expect(forge).toHaveTextContent("github");
  });
});
