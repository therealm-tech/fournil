const FILTER = "[data-fournil-filter]";

export function labelReferenceCells(): void {
	for (const table of document.querySelectorAll<HTMLTableElement>(".fournil-reference table")) {
		const headers = [...table.querySelectorAll("thead th")].map(
			(th) => th.textContent?.trim() ?? "",
		);
		for (const row of table.querySelectorAll("tbody tr")) {
			for (const [index, cell] of [...row.children].entries()) {
				const label = headers[index];
				if (label) cell.setAttribute("data-label", label);
				if (cell.textContent?.trim() === "required") cell.classList.add("required");
			}
		}
	}
}

export function matches(text: string, query: string): boolean {
	const words = query.toLowerCase().split(/\s+/).filter(Boolean);
	const haystack = text.toLowerCase();
	return words.every((word) => haystack.includes(word));
}

export function wireReferenceFilter(): void {
	const input = document.querySelector<HTMLInputElement>(FILTER);
	if (!input) return;
	const rows = [...document.querySelectorAll<HTMLTableRowElement>(".fournil-reference tbody tr")];
	input.addEventListener("input", () => {
		for (const row of rows) row.hidden = !matches(row.textContent ?? "", input.value);
	});
}
