import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { planVersions } from "./plan.ts";

describe("planVersions", () => {
	it("serves the default branch at the root when nothing is released", () => {
		const versions = planVersions([], "HEAD");

		assert.deepEqual(versions, [{ label: "next", path: "/", latest: true, ref: "HEAD" }]);
	});

	it("serves the newest release at the root and the default branch at next", () => {
		const versions = planVersions(["v1.1.0", "v1.2.0"], "HEAD");

		assert.deepEqual(versions, [
			{ label: "next", path: "/next/", latest: false, ref: "HEAD" },
			{ label: "v1.2", path: "/", latest: true, ref: "v1.2.0" },
			{ label: "v1.1", path: "/v1.1/", latest: false, ref: "v1.1.0" },
		]);
	});

	it("builds each minor release from its last patch", () => {
		const versions = planVersions(["v1.2.0", "v1.2.10", "v1.2.9"], "HEAD");

		assert.equal(versions.find((v) => v.label === "v1.2")?.ref, "v1.2.10");
	});

	it("never takes a pre-release tag for a version", () => {
		const versions = planVersions(["v2.0.0-rc1", "v1.0.0"], "HEAD");

		assert.deepEqual(
			versions.map((v) => v.label),
			["next", "v1.0"],
		);
	});

	it("orders minors by number, not by text", () => {
		const versions = planVersions(["v1.9.0", "v1.10.0"], "HEAD");

		assert.equal(versions.find((v) => v.latest)?.label, "v1.10");
	});
});
