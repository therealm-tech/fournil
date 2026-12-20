export type PageKind = "guide" | "reference" | "other";

export function pageKind(id: string): PageKind {
	if (["operate/", "modes/", "use/"].some((group) => id.startsWith(group))) return "guide";
	if (id.startsWith("reference/")) return "reference";
	return "other";
}
