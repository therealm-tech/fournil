import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { readSiteBuild } from "./versions.ts";

const VERSIONS = JSON.stringify([
	{ label: "next", path: "/next/", latest: false, ref: "HEAD" },
	{ label: "v1.2", path: "/", latest: true, ref: "v1.2.3" },
]);

describe("readSiteBuild", () => {
	it("builds a single version at the root when nothing is set", () => {
		const build = readSiteBuild({});

		assert.deepEqual(build, { versions: [], current: undefined, srcDir: "./src" });
	});

	it("finds the version being built in the list", () => {
		const build = readSiteBuild({ FOURNIL_DOCS_VERSIONS: VERSIONS, FOURNIL_DOCS_VERSION: "next" });

		assert.equal(build.current?.path, "/next/");
	});

	it("builds from the staged sources it is given", () => {
		const build = readSiteBuild({ FOURNIL_DOCS_SRC_DIR: ".versions/v1.2/docs/src" });

		assert.equal(build.srcDir, ".versions/v1.2/docs/src");
	});

	it("refuses a version missing from the list", () => {
		const read = () =>
			readSiteBuild({ FOURNIL_DOCS_VERSIONS: VERSIONS, FOURNIL_DOCS_VERSION: "v0.9" });

		assert.throws(read, /v0\.9/);
	});

	it("refuses a list whose path is not a site path", () => {
		const versions = JSON.stringify([{ label: "x", path: "../x", latest: true, ref: "HEAD" }]);

		const read = () => readSiteBuild({ FOURNIL_DOCS_VERSIONS: versions });

		assert.throws(read);
	});
});
