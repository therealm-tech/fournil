import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { underRoot } from "./site.ts";

describe("underRoot", () => {
	it("serves the latest release at the site's root", () => {
		const path = underRoot("/", "/fournil/");

		assert.equal(path, "/fournil/");
	});

	it("serves another version under the site's root", () => {
		const path = underRoot("/next/", "/fournil/");

		assert.equal(path, "/fournil/next/");
	});

	it("leaves a version path alone on a site served at the domain's root", () => {
		const path = underRoot("/v1.1/", "/");

		assert.equal(path, "/v1.1/");
	});
});
