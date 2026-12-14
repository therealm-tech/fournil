import { screen } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderAt } from "../test/render";
import { server } from "../test/setup";
import { sampleData } from "./fake/data";

describe("App", () => {
  it("offers the forges to log in with when the API wants a login", async () => {
    server.use(
      http.get("/api/v1/projects", () =>
        HttpResponse.json(
          { type: "unauthenticated", title: "log in", status: 401 },
          { status: 401 },
        ),
      ),
    );

    renderAt("/runs");

    const github = await screen.findByRole("link", { name: "Log in with GitHub (github.com)" });
    expect(github).toHaveAttribute("href", "/auth/github/login?returnTo=%2Fruns");
  });

  it("names the forge to log in to for a project's hidden repositories", async () => {
    const data = sampleData();
    data.projects = data.projects.map((project) => ({ ...project, loginNeeded: ["gitlab"] }));

    renderAt("/runs", data);

    expect(
      await screen.findByRole("link", { name: "Log in with GitLab (gitlab.example.com)" }),
    ).toBeInTheDocument();
  });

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
