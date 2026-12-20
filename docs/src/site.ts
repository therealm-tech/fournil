// Where GitHub Pages serves the site: the organisation's domain, under the repository's name.
export const SITE_ORIGIN = "https://therealm-tech.github.io";
export const SITE_ROOT = "/fournil/";

export function underRoot(versionPath: string, root: string = SITE_ROOT): string {
	return root.replace(/\/$/, "") + versionPath;
}
