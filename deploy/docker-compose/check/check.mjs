// Has the deployment of `task test:compose` complete two runs: it serves a GitLab with one ticket
// and a model that answers as each role does, both fake, then sets a workspace up through the web
// UI's API, as a person would, and waits for the runs' ends.
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, readFileSync } from "node:fs";
import { createServer } from "node:https";
import { tmpdir } from "node:os";
import { join } from "node:path";

const FORGE = "https://forge.test";
const UI = "http://127.0.0.1:8080";
const TOKEN = "glpat-check";
const MODEL_KEY = "model-check";
const DEADLINE = Date.now() + 5 * 60_000;

const root = mkdtempSync(join(tmpdir(), "forge-"));
const bare = join(root, "acme/shop.git");
const git = (...args) =>
	execFileSync("git", args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
git("init", "--quiet", "--bare", "--initial-branch=main", bare);
const identity = ["-c", "user.name=check", "-c", "user.email=check@forge.test"];
const tree = git("-C", bare, "hash-object", "-t", "tree", "-w", "/dev/null");
const head = git("-C", bare, ...identity, "commit-tree", tree, "-m", "start");
git("-C", bare, "update-ref", "refs/heads/main", head);

const alice = { id: 7, username: "alice" };
const createdAt = new Date().toISOString();
const labels = new Set(["fournil::ready"]);
const labelEvents = [{ user: alice, created_at: createdAt, label: { name: "fournil::ready" }, action: "add" }];
const notes = [];
const issue = () => ({
	iid: 1,
	title: "Print the version",
	description: "`shop --version` prints `shop 1.0.0`.",
	state: "opened",
	labels: [...labels],
	author: alice,
	moved_to_id: null,
	duplicated_to_id: null,
});
const project = {
	id: 1,
	path_with_namespace: "acme/shop",
	description: "",
	default_branch: "main",
	only_allow_merge_if_pipeline_succeeds: false,
};

function relabel({ add_labels: added = "", remove_labels: removed = "" }) {
	const change = (names, action) => {
		for (const name of names.split(",").filter(Boolean)) {
			if (labels.has(name) === (action === "add")) continue;
			labels[action === "add" ? "add" : "delete"](name);
			labelEvents.push({ user: alice, created_at: new Date().toISOString(), label: { name }, action });
		}
	};
	change(removed, "remove");
	change(added, "add");
	return issue();
}

function comment({ body }) {
	const note = { id: notes.length + 1, body, author: alice, created_at: new Date().toISOString(), system: false };
	notes.push(note);
	return note;
}

const SHOP = "/projects/acme%2Fshop";
const api = {
	"GET /personal_access_tokens/self": () => ({ scopes: ["api"], expires_at: null, active: true, revoked: false }),
	"GET /user": () => alice,
	"GET /projects": () => [project],
	[`GET ${SHOP}`]: () => project,
	"GET /projects/1/repository/branches/main": () => ({ commit: { id: head } }),
	[`GET ${SHOP}/issues`]: () => [issue()],
	[`GET ${SHOP}/issues/1`]: issue,
	[`PUT ${SHOP}/issues/1`]: relabel,
	[`GET ${SHOP}/issues/1/resource_label_events`]: () => labelEvents,
	[`GET ${SHOP}/issues/1/links`]: () => [],
	[`GET ${SHOP}/issues/1/notes`]: () => notes,
	[`POST ${SHOP}/issues/1/notes`]: comment,
	[`GET ${SHOP}/members/all/7`]: () => ({ access_level: 40 }),
	[`GET ${SHOP}/merge_requests`]: () => [],
};

/** What the author's model has the agent run, and what that prints in the tools container alone. */
const COMMAND = "command -v fournil-prepare mise pi; env | grep _TOKEN; true";
const EXPECTED = "/usr/local/bin/fournil-prepare\n/usr/local/bin/mise";
let printed;

function complete(request) {
	const author = (request.tools ?? []).some((tool) => tool.function?.name === "bash");
	const last = request.messages.at(-1);
	if (last.role === "tool") {
		printed = typeof last.content === "string" ? last.content : last.content.map((part) => part.text).join("");
	}
	const outcome = author ? { outcome: "nothing_to_do", reason: "a check" } : { outcome: "ready" };
	const chunk = (fields) =>
		`data: ${JSON.stringify({ id: "c1", object: "chat.completion.chunk", created: 1, model: "fake", ...fields })}\n\n`;
	const content = `\`\`\`json\n${JSON.stringify(outcome)}\n\`\`\``;
	const call = { index: 0, id: "call1", type: "function", function: { name: "bash", arguments: JSON.stringify({ command: COMMAND }) } };
	const runs = author && printed === undefined;
	const delta = runs ? { role: "assistant", tool_calls: [call] } : { role: "assistant", content };
	return [
		chunk({ choices: [{ index: 0, delta }] }),
		chunk({ choices: [{ index: 0, delta: {}, finish_reason: runs ? "tool_calls" : "stop" }] }),
		chunk({ choices: [], usage: { prompt_tokens: 1000, completion_tokens: 50, total_tokens: 1050 } }),
		"data: [DONE]\n\n",
	].join("");
}

/** Hands the request to git's own server, a CGI program. */
function serveGit(request, response, url, body) {
	const cgi = spawn("git", ["http-backend"], {
		env: {
			PATH: process.env.PATH,
			GIT_PROJECT_ROOT: root,
			GIT_HTTP_EXPORT_ALL: "1",
			PATH_INFO: url.pathname,
			QUERY_STRING: url.search.slice(1),
			REQUEST_METHOD: request.method,
			CONTENT_TYPE: request.headers["content-type"] ?? "",
			HTTP_CONTENT_ENCODING: request.headers["content-encoding"] ?? "",
			GIT_PROTOCOL: request.headers["git-protocol"] ?? "",
		},
	});
	const chunks = [];
	cgi.stdout.on("data", (chunk) => chunks.push(chunk));
	cgi.on("close", () => {
		const answer = Buffer.concat(chunks);
		const end = answer.indexOf("\r\n\r\n");
		for (const line of answer.subarray(0, end).toString().split("\r\n")) {
			const [name, value] = line.split(": ");
			if (name === "Status") response.statusCode = Number.parseInt(value, 10);
			else response.setHeader(name, value);
		}
		response.end(answer.subarray(end + 4));
	});
	cgi.stdin.end(body);
}

function answer(request, response, body) {
	const url = new URL(request.url, FORGE);
	const json = (status, value) => {
		response.writeHead(status, { "content-type": "application/json" });
		response.end(JSON.stringify(value));
	};
	if (url.pathname.startsWith("/acme/shop.git/")) return serveGit(request, response, url, body);
	if (url.pathname.startsWith("/v1/")) {
		if (request.headers.authorization !== `Bearer ${MODEL_KEY}`) return json(401, { error: "unauthorized" });
		if (url.pathname === "/v1/models") return json(200, { object: "list", data: [{ id: "fake", object: "model" }] });
		response.writeHead(200, { "content-type": "text/event-stream" });
		return response.end(complete(JSON.parse(body)));
	}
	if (request.headers["private-token"] !== TOKEN) return json(401, { message: "401 Unauthorized" });
	const route = `${request.method} ${url.pathname.replace("/api/v4", "")}`;
	if (!api[route]) {
		console.log(`the fake forge does not serve ${route}`);
		return json(404, { message: "404 Not found" });
	}
	return json(200, api[route](body.length > 0 ? JSON.parse(body) : {}));
}

const certificate = { key: readFileSync("/check/forge.key"), cert: readFileSync("/check/forge.crt") };
createServer(certificate, (request, response) => {
	const chunks = [];
	request.on("data", (chunk) => chunks.push(chunk));
	request.on("end", () => answer(request, response, Buffer.concat(chunks)));
}).listen(443);

let cookie = "";
async function call(method, path, body) {
	const response = await fetch(`${UI}/api/v1${path}`, {
		method,
		headers: { origin: UI, cookie, ...(body && { "content-type": "application/json" }) },
		body: body && JSON.stringify(body),
	});
	const text = await response.text();
	if (!response.ok) throw new Error(`${method} ${path} answered ${response.status}: ${text}`);
	cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie;
	return text ? JSON.parse(text) : undefined;
}

/** What `attempt` gives once it gives something, tried again until the deadline. */
async function until(what, attempt) {
	let last;
	while (Date.now() < DEADLINE) {
		try {
			const found = await attempt();
			if (found) return found;
		} catch (error) {
			last = error;
		}
		await new Promise((resolve) => setTimeout(resolve, 1000));
	}
	throw new Error(`timed out waiting for ${what}`, { cause: last });
}

async function check() {
	const password = readFileSync("/run/secrets/super-admin-password", "utf8").trim();
	await until("the web UI", () => fetch(`${UI}/api/v1/session`).then((response) => response.ok));
	await call("POST", "/session", { email: "ops@example.com", password });
	await call("POST", "/workspaces", { slug: "check", name: "Check" });
	const provider = await call("POST", "/workspaces/check/model-providers", {
		name: "Fake",
		kind: "openaiCompatible",
		baseUrl: `${FORGE}/v1`,
		credential: MODEL_KEY,
		models: [{ id: "fake" }],
	});
	const choice = { providerId: provider.id, model: "fake" };
	await call("PUT", "/workspaces/check/defaults", {
		models: { specCheck: choice, author: choice, reviewer: choice },
	});
	const connection = await call("POST", "/workspaces/check/forge-connections", {
		name: "Fake",
		kind: "gitlabToken",
		url: FORGE,
		credential: TOKEN,
	});
	await until("the repository to be attached", async () => {
		await call("POST", "/workspaces/check/repositories", {
			connectionId: connection.id,
			usage: "managed",
			paths: ["acme/shop"],
		});
		return true;
	});
	for (const role of ["spec_check", "author"]) {
		const run = await until(`the end of the ${role} run`, async () => {
			const { items } = await call("GET", "/workspaces/check/runs?active=false");
			return items.find((run) => run.role === role);
		});
		if (run.end !== "finished") throw new Error(`the ${role} run ended as ${run.end}`);
		console.log(`the ${role} run finished: ${JSON.stringify(run.outcome)}`);
	}
	if (printed?.trim() !== EXPECTED) throw new Error(`the author's command printed ${JSON.stringify(printed)}`);
	console.log("the author's command ran in the tools container");
}

check().then(
	() => process.exit(0),
	(error) => {
		console.error(error);
		process.exit(1);
	},
);
