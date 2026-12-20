// Builds every version of the site into dist/: the default branch's sources around the content
// of each release tag, as planned by plan.ts.
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, mkdirSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import type { Version } from "../src/versions.ts";
import { planVersions } from "./plan.ts";

const DOCS = resolve(import.meta.dirname, "..");
const REPO = resolve(DOCS, "..");
const CONTENT = "docs/src/content/docs";
const STAGING = join(DOCS, ".versions");
const DIST = join(DOCS, "dist");

function log(event: string, fields: Record<string, string> = {}): void {
	const pairs = Object.entries(fields).map(([key, value]) => `${key}=${JSON.stringify(value)}`);
	process.stderr.write(`${[`event=${event}`, ...pairs].join(" ")}\n`);
}

function git(...args: string[]): string {
	return execFileSync("git", args, { cwd: REPO, encoding: "utf8" });
}

function holdsContent(tag: string): boolean {
	return spawnSync("git", ["cat-file", "-e", `${tag}:${CONTENT}`], { cwd: REPO }).status === 0;
}

function stage(version: Version): string {
	const root = join(STAGING, version.label);
	mkdirSync(join(root, "docs"), { recursive: true });
	cpSync(join(DOCS, "src"), join(root, "docs", "src"), { recursive: true });
	cpSync(join(REPO, "assets"), join(root, "assets"), { recursive: true });
	rmSync(join(root, CONTENT), { recursive: true, force: true });
	execFileSync(
		"sh",
		["-c", 'git archive "$1" "$2" | tar -x -C "$3"', "sh", version.ref, CONTENT, root],
		{
			cwd: REPO,
			stdio: ["ignore", "inherit", "inherit"],
		},
	);
	return join(root, "docs", "src");
}

function build(version: Version, versions: Version[], srcDir: string | undefined): void {
	const outDir = join(STAGING, "out", version.label);
	log("version.build", { label: version.label, path: version.path, ref: version.ref });
	const env: NodeJS.ProcessEnv = {
		...process.env,
		FOURNIL_DOCS_VERSIONS: JSON.stringify(versions),
		FOURNIL_DOCS_VERSION: version.label,
	};
	if (srcDir) env.FOURNIL_DOCS_SRC_DIR = srcDir;
	const result = spawnSync("npx", ["astro", "build", "--force", "--outDir", outDir], {
		cwd: DOCS,
		env,
		stdio: "inherit",
	});
	if (result.status !== 0) throw new Error(`astro build failed for ${version.label}`);
	cpSync(outDir, join(DIST, version.path), { recursive: true });
}

const tags = git("tag", "--list", "v*").split("\n").filter(Boolean).filter(holdsContent);
const versions = planVersions(tags, "HEAD");
log("versions.planned", { labels: versions.map((v) => v.label).join(",") });

rmSync(DIST, { recursive: true, force: true });
try {
	for (const version of versions) {
		build(version, versions, version.ref === "HEAD" ? undefined : stage(version));
	}
} finally {
	rmSync(STAGING, { recursive: true, force: true });
}
log("versions.built", { dist: DIST });
