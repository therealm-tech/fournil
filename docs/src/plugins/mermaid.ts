import { defineMdastPlugin } from "satteri";

function escapeHtml(text: string): string {
	return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
}

// A mermaid block becomes a `<pre class="mermaid">` holding its source, which the browser draws
// (src/mermaid-client.ts); the syntax highlighter never sees it. Raw HTML rather than an element
// node: Sätteri strips the leading whitespace of a text child, the diagram's indentation.
export function mermaidBlocks() {
	return defineMdastPlugin({
		name: "mermaid-blocks",
		code(node, ctx) {
			if (node.lang !== "mermaid") return;
			ctx.replaceNode(node, {
				type: "html",
				value: `<pre class="mermaid">${escapeHtml(node.value)}</pre>`,
			});
		},
	});
}
