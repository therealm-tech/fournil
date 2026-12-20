import { satteri } from "@astrojs/markdown-satteri";
import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";
import starlightLinksValidator from "starlight-links-validator";
import starlightLlmsTxt from "starlight-llms-txt";
import { baseLinks } from "./src/plugins/base-links.ts";
import { mermaidBlocks } from "./src/plugins/mermaid.ts";
import { readSiteBuild } from "./src/versions.ts";

const SITE = "https://fournil.therealm.tech";
const build = readSiteBuild(process.env);
const base = build.current?.path ?? "/";

function llmsDetails(): string | undefined {
	if (build.versions.length < 2 || !build.current) return undefined;
	const others = build.versions
		.filter((v) => v !== build.current)
		.map((v) => `${v.label}: ${SITE}${v.path}llms.txt`)
		.join(", ");
	return `This file covers fournil ${build.current.label}. Other versions: ${others}.`;
}

const details = llmsDetails();

export default defineConfig({
	site: SITE,
	base,
	srcDir: build.srcDir,
	trailingSlash: "always",
	markdown: {
		processor: satteri({ mdastPlugins: [baseLinks(base), mermaidBlocks()] }),
	},
	integrations: [
		starlight({
			title: "Fournil",
			description:
				"A headless software factory: coding agents work through your tickets, and a closed milestone ships a release.",
			logo: { src: "../assets/logo.svg" },
			favicon: "/favicon.svg",
			social: [
				{ icon: "github", label: "GitHub", href: "https://github.com/therealm-tech/fournil" },
			],
			editLink: { baseUrl: "https://github.com/therealm-tech/fournil/edit/main/docs/" },
			customCss: ["./src/styles/theme.css"],
			components: {
				Banner: "./src/components/Banner.astro",
				MarkdownContent: "./src/components/MarkdownContent.astro",
				SocialIcons: "./src/components/SocialIcons.astro",
			},
			sidebar: [
				{ label: "Guides", items: [{ autogenerate: { directory: "guides" } }] },
				{ label: "Architecture", items: [{ autogenerate: { directory: "architecture" } }] },
				{ label: "Reference", items: [{ autogenerate: { directory: "reference" } }] },
			],
			plugins: [
				starlightLinksValidator({ errorOnRelativeLinks: true }),
				starlightLlmsTxt(details ? { details } : {}),
			],
		}),
	],
});
