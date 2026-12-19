import { describe, expect, it } from "vitest";
import { engineState } from "./ruleEngines";
import { dicts } from "./i18n";

const { en, zh } = dicts;

describe("engineState", () => {
  it("no engine", () => expect(engineState([])).toBe("none"));
  it("only the custom rules: the built-in rules are off", () => expect(engineState(["rules.custom"])).toBe("custom_only"));
  it("the built-in rules on", () => {
    expect(engineState(["rules.core"])).toBe("ok");
    expect(engineState(["rules.core", "rules.custom"])).toBe("ok");
  });
  it("another engine in place of rules.core is not a warning", () => {
    expect(engineState(["rules.acme"])).toBe("ok");
    expect(engineState(["rules.acme", "rules.custom"])).toBe("ok");
  });
});

describe("warnings in both languages", () => {
  const keys = ["noEngineTitle", "noEngineText", "noEngineFix", "noEngineRules", "coreOffTitle", "coreOffText", "coreOffFix", "coreOffRules"] as const;
  it.each(keys)("%s", (k) => {
    expect(en[k]).toBeTruthy();
    expect(zh[k]).toBeTruthy();
    expect(zh[k]).not.toBe(en[k]);
  });
});
