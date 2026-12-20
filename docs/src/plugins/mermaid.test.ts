import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { markdownToHtml } from "satteri";
import { mermaidBlocks } from "./mermaid.ts";

describe("mermaidBlocks", () => {
	it("turns a mermaid block into a pre the browser draws", () => {
		const { html } = markdownToHtml('```mermaid\nflowchart LR\n  a["a"] --> b\n```', {
			mdastPlugins: [mermaidBlocks()],
		});

		assert.equal(html.trim(), '<pre class="mermaid">flowchart LR\n  a["a"] --&gt; b</pre>');
	});

	it("leaves a block in another language to the highlighter", () => {
		const { html } = markdownToHtml("```toml\nstate_dir = 1\n```", {
			mdastPlugins: [mermaidBlocks()],
		});

		assert.match(html, /<code class="language-toml">/);
	});
});
