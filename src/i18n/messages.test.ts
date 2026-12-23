import { describe, expect, it } from "vitest";
import messages from "./messages";

const locales = Object.keys(messages) as Array<keyof typeof messages>;
const base = messages[locales[0]] as Record<string, string>;

function placeholders(value: string) {
  return [...new Set(value.match(/\{[A-Za-z0-9_]+\}/g) ?? [])].sort();
}

describe("translations", () => {
  it("defines the same keys for every locale", () => {
    const expected = Object.keys(base).sort();
    for (const locale of locales.slice(1)) {
      expect(Object.keys(messages[locale]).sort(), locale).toEqual(expected);
    }
  });

  it("keeps placeholders identical in every translation", () => {
    for (const locale of locales.slice(1)) {
      for (const key of Object.keys(base)) {
        const translated = (messages[locale] as Record<string, string>)[key];
        expect(placeholders(translated), `${locale}:${key}`).toEqual(placeholders(base[key]));
      }
    }
  });

  it("includes the labels used by onboarding, sidebar and accessibility controls", () => {
    for (const locale of locales) {
      const labels = messages[locale] as Record<string, string>;
      for (const key of [
        "onboardingStepOf", "expandSidebar", "collapseSidebar", "mainNavigation",
        "keywords", "offlineModelsTitle", "restoreDefault",
      ]) {
        expect(labels[key], `${locale}:${key}`).toBeTruthy();
      }
    }
  });
});
