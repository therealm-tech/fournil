import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { renderInBrowserAt } from "../../test/render";
import { server } from "../../test/setup";

describe("Reset", () => {
  it("sets the password with the link's secret", async () => {
    let sent: unknown;
    server.use(
      http.post("/api/v1/password-changes", async ({ request }) => {
        sent = await request.json();
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    renderInBrowserAt("/reset#the-secret");

    await user.type(await screen.findByLabelText("Password"), "a brand new password");
    await user.click(screen.getByRole("button", { name: "Save password" }));

    await waitFor(() =>
      expect(sent).toEqual({ resetToken: "the-secret", password: "a brand new password" }),
    );
  });
});
