import { sse } from "msw";
import { sampleData } from "./data";
import { createHandlers } from "./handlers";

/** Serves the sample data in place of the API, for `vite` without a `fournil ui` behind it. */
export async function startFakeApi(): Promise<void> {
  const { network } = await import("virtual:msw");
  const updates = sse<{ heartbeat: string }>("/api/v1/workspaces/:slug/updates", ({ client }) => {
    client.send({
      event: "heartbeat",
      data: JSON.stringify({ indexedAt: new Date().toISOString() }),
    });
  });
  network.configure({ handlers: [...createHandlers(sampleData()), updates] });
  await network.enable();
}
