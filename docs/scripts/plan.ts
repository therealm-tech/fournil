import type { Version } from "../src/versions.ts";

const STABLE = /^v(\d+)\.(\d+)\.(\d+)$/;

interface Release {
	tag: string;
	major: number;
	minor: number;
	patch: number;
}

function parseRelease(tag: string): Release | undefined {
	const match = STABLE.exec(tag);
	if (!match) return undefined;
	const [, major, minor, patch] = match;
	return { tag, major: Number(major), minor: Number(minor), patch: Number(patch) };
}

function newestFirst(a: Release, b: Release): number {
	return b.major - a.major || b.minor - a.minor || b.patch - a.patch;
}

// Each minor release at its last patch, the newest at `/`, the default branch at `/next/`;
// with no release, the default branch takes `/`.
export function planVersions(tags: string[], defaultRef: string): Version[] {
	const lastPatches = new Map<string, Release>();
	for (const release of tags.map(parseRelease).filter((r) => r !== undefined)) {
		const minor = `v${release.major}.${release.minor}`;
		const known = lastPatches.get(minor);
		if (!known || release.patch > known.patch) lastPatches.set(minor, release);
	}
	const releases = [...lastPatches.entries()].sort(([, a], [, b]) => newestFirst(a, b));
	if (releases.length === 0) {
		return [{ label: "next", path: "/", latest: true, ref: defaultRef }];
	}
	return [
		{ label: "next", path: "/next/", latest: false, ref: defaultRef },
		...releases.map(([label, release], index) => ({
			label,
			path: index === 0 ? "/" : `/${label}/`,
			latest: index === 0,
			ref: release.tag,
		})),
	];
}
