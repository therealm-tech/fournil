export const MAX_SLUG = 40;

/** The API's rule for a slug, as an `<input pattern>`: lowercase letters, digits, inner hyphens. */
export const SLUG_PATTERN = "[a-z0-9]([a-z0-9\\-]*[a-z0-9])?";

/** A slug made from a workspace's name: "Acme Labs" gives "acme-labs". */
export function suggestSlug(name: string): string {
  return name
    .normalize("NFD")
    .replace(/\p{Diacritic}/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+/, "")
    .slice(0, MAX_SLUG)
    .replace(/-+$/, "");
}
