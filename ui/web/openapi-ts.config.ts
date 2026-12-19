import { defineConfig } from "@hey-api/openapi-ts";

type Schema = { format?: string; [key: string]: unknown };

// The zod plugin turns every `uint64` into a `BigInt`, while the generated types say `number`.
// The API's `uint64`s, a page's `total` and counts of tokens, stay far below 2^53: read them as
// numbers.
function dropUint64(node: unknown): void {
  if (Array.isArray(node)) {
    node.forEach(dropUint64);
  } else if (node !== null && typeof node === "object") {
    const schema = node as Schema;
    if (schema.format === "uint64") {
      delete schema.format;
    }
    Object.values(schema).forEach(dropUint64);
  }
}

export default defineConfig({
  input: "openapi.json",
  output: "src/api/generated",
  parser: {
    patch: {
      input: (spec) => dropUint64(spec),
    },
  },
  plugins: ["zod"],
});
