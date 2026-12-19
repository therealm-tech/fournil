import { describe, expect, it } from "vitest";
import type { ModelProviderResponse, ModelResponse } from "./api/types";
import { latestOf, priced, suggestedModels } from "./models";

function models(...ids: string[]): ModelResponse[] {
  return ids.map((id) => ({ id, inputUsdPerMtok: 1, outputUsdPerMtok: 5 }));
}

function provider(kind: ModelProviderResponse["kind"]): ModelProviderResponse {
  return {
    id: "p1",
    name: "main",
    kind,
    credentialStored: true,
    models: [],
    createdAt: "2026-12-01T00:00:00Z",
    updatedAt: "2026-12-01T00:00:00Z",
  };
}

const ANTHROPIC = models(
  "claude-haiku-4-5",
  "claude-haiku-4-5-20251001",
  "claude-haiku-5-5",
  "claude-opus-4-8",
  "claude-opus-5",
  "claude-opus-5-5",
  "claude-sonnet-4-6",
  "claude-sonnet-5-5",
);

describe("latestOf", () => {
  it("takes the highest version of a family", () => {
    expect(latestOf(ANTHROPIC, "opus")).toBe("claude-opus-5-5");
  });

  it("ranks a minor version above the bare major", () => {
    expect(latestOf(models("claude-opus-5-5", "claude-opus-5"), "opus")).toBe("claude-opus-5-5");
  });

  it("skips dated snapshots", () => {
    expect(latestOf(models("claude-haiku-4-5-20251001"), "haiku")).toBeUndefined();
  });
});

describe("suggestedModels", () => {
  it("puts haiku on the spec check, opus on authoring and reviewing, sonnet on releases", () => {
    const suggested = suggestedModels(provider("anthropicApiKey"), ANTHROPIC);

    expect(suggested).toEqual({
      specCheck: { providerId: "p1", model: "claude-haiku-5-5" },
      author: { providerId: "p1", model: "claude-opus-5-5" },
      reviewer: { providerId: "p1", model: "claude-opus-5-5" },
      releaser: { providerId: "p1", model: "claude-sonnet-5-5" },
    });
  });

  it("puts an endpoint's one model on every role", () => {
    const suggested = suggestedModels(provider("openaiCompatible"), models("qwen3-coder"));

    expect(Object.values(suggested).map((choice) => choice.model)).toEqual([
      "qwen3-coder",
      "qwen3-coder",
      "qwen3-coder",
      "qwen3-coder",
    ]);
  });
});

describe("priced", () => {
  it("needs both prices", () => {
    expect(priced({ id: "m", inputUsdPerMtok: 1, outputUsdPerMtok: null })).toBe(false);
  });
});
