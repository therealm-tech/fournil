import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { matches } from "./reference-client.ts";

describe("matches", () => {
	it("keeps a row holding every word of the query, in any case", () => {
		assert.equal(matches("runner.docker.memory size 4g", "Docker MEMORY"), true);
	});

	it("drops a row missing one word of the query", () => {
		assert.equal(matches("runner.docker.memory size 4g", "docker broker"), false);
	});

	it("keeps every row for an empty query", () => {
		assert.equal(matches("timing.poll_interval", "  "), true);
	});
});
