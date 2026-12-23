import { expect, it } from "vitest";
import type { EventResponse } from "./api/types";
import { summarize } from "./events";

it("names the tickets a stuck ticket waits for", () => {
  const event = {
    type: "tech.therealm.fournil.ticket.stuck",
    data: {
      waitsOn: [
        { forge: "corp", repository: "platform/auth", issue: 3 },
        { forge: "github", repository: "acme/shop", issue: 40 },
      ],
    },
  } as unknown as EventResponse;

  const summary = summarize(event);

  expect(summary.label).toBe("Blocked for too long, waiting for platform/auth#3, acme/shop#40");
});
