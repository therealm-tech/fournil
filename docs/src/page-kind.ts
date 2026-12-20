export type PageKind = "guide" | "reference" | "other";

export function pageKind(id: string): PageKind {
	if (id.startsWith("operate/") || id.startsWith("use/")) return "guide";
	if (id.startsWith("reference/")) return "reference";
	return "other";
}
