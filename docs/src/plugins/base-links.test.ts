import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { markdownToHtml } from "satteri";
import { baseLinks, prefixBase } from "./base-links.ts";

describe("prefixBase", () => {
	it("prefixes a root-absolute path with the base", () => {
		const url = prefixBase("/operate/deploy/", "/next/");

		assert.equal(url, "/next/operate/deploy/");
	});

	it("leaves a path alone when the base is the root", () => {
		const url = prefixBase("/operate/deploy/", "/");

		assert.equal(url, "/operate/deploy/");
	});

	it("leaves an external URL alone", () => {
		const url = prefixBase("https://github.com/therealm-tech/fournil", "/next/");

		assert.equal(url, "https://github.com/therealm-tech/fournil");
	});

	it("leaves a protocol-relative URL alone", () => {
		const url = prefixBase("//example.com/x", "/next/");

		assert.equal(url, "//example.com/x");
	});

	it("leaves an anchor alone", () => {
		const url = prefixBase("#threat-model", "/next/");

		assert.equal(url, "#threat-model");
	});
});

describe("baseLinks", () => {
	it("prefixes an inline link", () => {
		const { html } = markdownToHtml("[runs](/architecture/runs/)", {
			mdastPlugins: [baseLinks("/v1.2/")],
		});

		assert.match(html, /href="\/v1\.2\/architecture\/runs\/"/);
	});

	it("prefixes a reference definition", () => {
		const { html } = markdownToHtml("[runs][r]\n\n[r]: /architecture/runs/", {
			mdastPlugins: [baseLinks("/v1.2/")],
		});

		assert.match(html, /href="\/v1\.2\/architecture\/runs\/"/);
	});
});
