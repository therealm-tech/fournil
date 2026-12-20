import assert from "node:assert/strict";
import { globSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import mermaid from "mermaid";

const pages = globSync("src/content/docs/**/*.md").sort();

function diagramsOf(page: string): string[] {
	const text = readFileSync(page, "utf8");
	return [...text.matchAll(/^```mermaid\n([\s\S]*?)^```$/gm)].map((match) => match[1] ?? "");
}

describe("the diagrams of the site", () => {
	for (const page of pages) {
		diagramsOf(page).forEach((diagram, index) => {
			it(`parses diagram ${index + 1} of ${page}`, async () => {
				const parsed = await mermaid.parse(diagram);

				assert.ok(parsed);
			});
		});
	}
});
