import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { pageKind } from "./page-kind.ts";

describe("pageKind", () => {
	it("makes a page of the operators' guides a guide", () => {
		assert.equal(pageKind("operate/deploy"), "guide");
	});

	it("makes an execution mode a guide", () => {
		assert.equal(pageKind("modes/local-distributed"), "guide");
	});

	it("makes a page of the teams' guides a guide", () => {
		assert.equal(pageKind("use/tickets"), "guide");
	});

	it("makes a reference page a reference", () => {
		assert.equal(pageKind("reference/configuration"), "reference");
	});

	it("leaves an architecture page as it is", () => {
		assert.equal(pageKind("architecture/runs"), "other");
	});
});
