import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { renderAt } from "../../test/render";
import { makeRelease, minutesAgo, sampleData } from "../fake/data";

describe("Releases", () => {
  it("links the release pull request waiting for a merge", async () => {
    renderAt("/w/acme/releases");

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });

    expect(within(release).getByRole("link", { name: /pull request #214/ })).toHaveAttribute(
      "href",
      "https://github.com/acme/api/pull/214",
    );
  });

  it("shows the note the release pull request holds now", async () => {
    renderAt("/w/acme/releases");

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });

    expect(within(release).getByText(/Refunds keep their currency/)).toBeInTheDocument();
  });

  it("says why a note lists the pull requests by title", async () => {
    const data = sampleData();
    data.releases = [
      makeRelease("api", "0.3.2", {
        state: "awaiting_merge",
        pullRequest: {
          number: 214,
          url: "https://github.com/acme/api/pull/214",
          openedAt: minutesAgo(5),
        },
        noteSource: "titles",
        noteReason: "the note cites #41, which is not in the release",
      }),
    ];

    renderAt("/w/acme/releases", data);

    expect(
      await screen.findByText(/set aside \(the note cites #41, which is not in the release\)/),
    ).toBeInTheDocument();
  });

  it("shows what the releaser spent on a release", async () => {
    renderAt("/w/acme/releases");

    const release = await screen.findByRole("region", { name: "0.3.2 in api on github" });

    expect(within(release).getByText(/Releaser/)).toHaveTextContent("$0.42");
  });

  it("lists what the next release waits on", async () => {
    renderAt("/w/acme/releases");

    const next = await screen.findByRole("region", { name: "Next: 0.4.0" });

    expect(within(next).getAllByText("No open ticket")[0]?.closest("li")).toHaveTextContent(
      "4 open",
    );
  });

  it("shows the latest published notes", async () => {
    renderAt("/w/acme/releases");

    const notes = await screen.findByRole("region", { name: "0.3.1 notes" });

    expect(within(notes).getByText(/Order search by customer email/)).toBeInTheDocument();
  });

  it("lists a published version once with every repository that released it", async () => {
    renderAt("/w/acme/releases");

    const published = await screen.findByRole("region", { name: "Published" });

    const row = within(published).getByRole("link", { name: "0.3.1" }).closest("tr");
    expect(row).toHaveTextContent("api github");
    expect(row).toHaveTextContent("web github");
    expect(row).toHaveTextContent("0.69");
  });

  it("renders a hostile note harmless", async () => {
    const data = sampleData();
    data.releases = [
      makeRelease("api", "0.3.1", {
        notes: "- <script>alert(1)</script> [docs](javascript:alert(1))",
      }),
    ];

    const { container } = renderAt("/w/acme/releases", data);

    const notes = await screen.findByRole("region", { name: "0.3.1 notes" });
    expect(within(notes).getByText(/<script>alert\(1\)<\/script>/)).toBeInTheDocument();
    expect(within(notes).queryByRole("link", { name: "docs" })).toBeNull();
    expect(container.querySelector("main script")).toBeNull();
  });
});
