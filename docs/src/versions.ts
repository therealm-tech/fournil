import { z } from "zod";

export const versionSchema = z.object({
	label: z.string().min(1),
	path: z.string().regex(/^\/([a-z0-9.-]+\/)?$/),
	latest: z.boolean(),
	ref: z.string().min(1),
});

export type Version = z.infer<typeof versionSchema>;

const versionsSchema = z.array(versionSchema);

export function parseVersions(json: string): Version[] {
	return versionsSchema.parse(JSON.parse(json));
}

export interface SiteBuild {
	versions: Version[];
	current: Version | undefined;
	srcDir: string;
}

export function readSiteBuild(env: Record<string, string | undefined>): SiteBuild {
	const versions = env.FOURNIL_DOCS_VERSIONS ? parseVersions(env.FOURNIL_DOCS_VERSIONS) : [];
	const label = env.FOURNIL_DOCS_VERSION;
	const current = label === undefined ? undefined : versions.find((v) => v.label === label);
	if (label !== undefined && current === undefined) {
		throw new Error(`FOURNIL_DOCS_VERSION=${label} is not in FOURNIL_DOCS_VERSIONS`);
	}
	return { versions, current, srcDir: env.FOURNIL_DOCS_SRC_DIR ?? "./src" };
}
