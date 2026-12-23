import { satteri } from "@astrojs/markdown-satteri";
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import starlightLinksValidator from "starlight-links-validator";
import starlightLlmsTxt from "starlight-llms-txt";
import { baseLinks } from "./src/plugins/base-links.ts";
import { mermaidBlocks } from "./src/plugins/mermaid.ts";
import { SITE_ORIGIN, underRoot } from "./src/site.ts";
import { readSiteBuild } from "./src/versions.ts";

const build = readSiteBuild(process.env);
const base = underRoot(build.current?.path ?? "/");

function llmsDetails(): string | undefined {
	if (build.versions.length < 2 || !build.current) return undefined;
	const others = build.versions
		.filter((v) => v !== build.current)
		.map((v) => `${v.label}: ${SITE_ORIGIN}${underRoot(v.path)}llms.txt`)
		.join(", ");
	return `This file covers Fournil ${build.current.label}. Other versions: ${others}.`;
}

const details = llmsDetails();

export default defineConfig({
	site: SITE_ORIGIN,
	base,
	srcDir: build.srcDir,
	trailingSlash: "always",
	// The logo is the repository's own, in ../assets: without this, `astro dev` answers 403 for
	// it, since Vite serves nothing outside docs/ by default. The build is unaffected.
	vite: { server: { fs: { allow: [".."] } } },
	markdown: {
		processor: satteri({ mdastPlugins: [baseLinks(base), mermaidBlocks()] }),
	},
	integrations: [
		starlight({
			title: "Fournil",
			description:
				"A software factory: coding agents work through your tickets, from a labelled issue to a merged pull request.",
			logo: { src: "../assets/logo.svg" },
			favicon: "/favicon.svg",
			social: [
				{ icon: "github", label: "GitHub", href: "https://github.com/therealm-tech/fournil" },
			],
			editLink: { baseUrl: "https://github.com/therealm-tech/fournil/edit/main/docs/" },
			customCss: [
				"@fontsource-variable/inter",
				"@fontsource-variable/jetbrains-mono",
				"./src/styles/theme.css",
			],
			components: {
				Banner: "./src/components/Banner.astro",
				MarkdownContent: "./src/components/MarkdownContent.astro",
				PageTitle: "./src/components/PageTitle.astro",
				SocialIcons: "./src/components/SocialIcons.astro",
			},
			sidebar: [
				{ label: "Run an instance", items: [{ autogenerate: { directory: "operate" } }] },
				{ label: "Execution modes", items: [{ autogenerate: { directory: "modes" } }] },
				{ label: "Use it with your team", items: [{ autogenerate: { directory: "use" } }] },
				{ label: "How the work flows", items: [{ autogenerate: { directory: "workflow" } }] },
				{ label: "How it is built", items: [{ autogenerate: { directory: "architecture" } }] },
				{ label: "Security", items: [{ autogenerate: { directory: "security" } }] },
				{ label: "Reference", items: [{ autogenerate: { directory: "reference" } }] },
			],
			plugins: [
				starlightLinksValidator({ errorOnRelativeLinks: true }),
				starlightLlmsTxt(details ? { details } : {}),
			],
		}),
	],
});
