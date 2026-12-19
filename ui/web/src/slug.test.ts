import { describe, expect, it } from "vitest";
import { MAX_SLUG, suggestSlug } from "./slug";

describe("suggestSlug", () => {
  it("lowercases the name and joins its words with hyphens", () => {
    expect(suggestSlug("Acme Labs")).toBe("acme-labs");
  });

  it("drops accents and punctuation", () => {
    expect(suggestSlug("  Équipe d'Été! ")).toBe("equipe-d-ete");
  });

  it("cuts a long name without leaving a trailing hyphen", () => {
    const slug = suggestSlug(`${"a".repeat(MAX_SLUG - 1)} b`);

    expect(slug).toBe("a".repeat(MAX_SLUG - 1));
  });
});
