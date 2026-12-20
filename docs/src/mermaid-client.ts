type Theme = "dark" | "light";

// Mermaid's "base" theme is the only one whose colours its variables fully set.
const PALETTES: Record<Theme, Record<string, string>> = {
	light: {
		background: "#fffdf9",
		primaryColor: "#ffffff",
		primaryBorderColor: "#d9c9b3",
		primaryTextColor: "#2b2b2b",
		secondaryColor: "#fbf6ef",
		tertiaryColor: "#fff4ea",
		lineColor: "#8a7f72",
		textColor: "#2b2b2b",
		clusterBkg: "#fff4ea",
		clusterBorder: "#e3a77f",
		edgeLabelBackground: "#fffdf9",
		actorBkg: "#fbf6ef",
		actorBorder: "#d9c9b3",
		signalColor: "#5c5249",
		noteBkgColor: "#fff4ea",
		noteBorderColor: "#e3a77f",
	},
	dark: {
		background: "#201b17",
		primaryColor: "#2e2823",
		primaryBorderColor: "#5c5249",
		primaryTextColor: "#f6ebdd",
		secondaryColor: "#2a231e",
		tertiaryColor: "#2a211b",
		lineColor: "#a59a8c",
		textColor: "#f6ebdd",
		clusterBkg: "#2a211b",
		clusterBorder: "#8a4a26",
		edgeLabelBackground: "#201b17",
		actorBkg: "#2e2823",
		actorBorder: "#5c5249",
		signalColor: "#d6cbbd",
		noteBkgColor: "#3a2618",
		noteBorderColor: "#8a4a26",
	},
};

// A diagram fits its frame, but shrinks to no less than this share of its size: below it, its
// labels cannot be read, and the frame scrolls instead.
const MIN_SCALE = 0.7;

function fitDiagram(block: HTMLPreElement): void {
	const svg = block.querySelector("svg");
	const width = svg?.viewBox.baseVal.width;
	if (!svg || !width) return;
	svg.style.width = `${width}px`;
	svg.style.maxWidth = "100%";
	svg.style.minWidth = `${Math.round(width * MIN_SCALE)}px`;
	svg.style.height = "auto";
}

function currentTheme(): Theme {
	return document.documentElement.dataset.theme === "light" ? "light" : "dark";
}

export async function drawDiagrams(): Promise<void> {
	const blocks = [...document.querySelectorAll<HTMLPreElement>("pre.mermaid")];
	if (blocks.length === 0) return;
	for (const block of blocks) block.dataset.source ??= block.textContent ?? "";
	const { default: mermaid } = await import("mermaid");

	let drawing = Promise.resolve();
	const draw = (theme: Theme) => {
		drawing = drawing.then(async () => {
			mermaid.initialize({
				startOnLoad: false,
				securityLevel: "strict",
				// At their natural size, wide diagrams scroll in their frame instead of shrinking
				// until their labels cannot be read.
				flowchart: { useMaxWidth: false },
				sequence: { useMaxWidth: false },
				state: { useMaxWidth: false },
				er: { useMaxWidth: false },
				theme: "base",
				themeVariables: {
					...PALETTES[theme],
					fontFamily: '"Inter Variable", system-ui, sans-serif',
					fontSize: "15px",
				},
			});
			for (const [index, block] of blocks.entries()) {
				const { svg } = await mermaid.render(`mermaid-${index}`, block.dataset.source ?? "");
				block.innerHTML = svg;
				fitDiagram(block);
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
