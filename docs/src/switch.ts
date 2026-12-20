export function switchVersion(pathname: string, fromBase: string, toBase: string): string {
	const rest = pathname.startsWith(fromBase) ? pathname.slice(fromBase.length) : "";
	return toBase + rest;
}
