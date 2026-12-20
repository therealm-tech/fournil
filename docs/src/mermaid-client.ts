type Theme = "dark" | "default";

function currentTheme(): Theme {
	return document.documentElement.dataset.theme === "light" ? "default" : "dark";
}

export async function drawDiagrams(): Promise<void> {
	const blocks = [...document.querySelectorAll<HTMLPreElement>("pre.mermaid")];
	if (blocks.length === 0) return;
	for (const block of blocks) block.dataset.source ??= block.textContent ?? "";
	const { default: mermaid } = await import("mermaid");

	let drawing = Promise.resolve();
	const draw = (theme: Theme) => {
		drawing = drawing.then(async () => {
			mermaid.initialize({ startOnLoad: false, theme, securityLevel: "strict" });
			for (const [index, block] of blocks.entries()) {
				const { svg } = await mermaid.render(`mermaid-${index}`, block.dataset.source ?? "");
				block.innerHTML = svg;
				block.dataset.drawn = theme;
			}
		});
	};

	draw(currentTheme());
	new MutationObserver(() => {
		const theme = currentTheme();
		if (blocks[0]?.dataset.drawn !== theme) draw(theme);
	}).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
}
