import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { switchVersion } from "./switch.ts";

describe("switchVersion", () => {
	it("keeps the page when moving from the latest release to next", () => {
		const path = switchVersion("/architecture/runs/", "/", "/next/");

		assert.equal(path, "/next/architecture/runs/");
	});

	it("keeps the page when moving from next to the latest release", () => {
		const path = switchVersion("/next/architecture/runs/", "/next/", "/");

		assert.equal(path, "/architecture/runs/");
	});

	it("opens the other version's home for a path outside the current base", () => {
		const path = switchVersion("/elsewhere/", "/next/", "/v1.1/");

		assert.equal(path, "/v1.1/");
	});
});
