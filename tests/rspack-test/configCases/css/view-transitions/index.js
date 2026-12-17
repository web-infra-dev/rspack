import * as styles from "./style.module.css";
import * as globalWrappers from "./global-wrappers.module.css";
import * as dashedOnly from "./dashed-only.module.css";
import * as customOnly from "./custom-only.module.css";
import * as disabled from "./disabled.module.css";

const fs = require("fs");
const path = require("path");

const css = fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

it("should scope view-transition declarations, selectors, reserved keywords, and wrappers", () => {
  expect(styles).toMatchObject({
    card: "demo-card",
    hero: "demo-hero",
    "card-group": "demo-card-group",
    "card-class": "demo-card-class",
    "fade-in": "demo-fade-in",
    "selector-only": "demo-selector-only",
    "--theme": "demo---theme",
    "--group-dashed": "demo---group-dashed",
    "--fade": "demo---fade",
    "--selector-only-dashed": "demo---selector-only-dashed",
    "local-wrapped": "demo-local-wrapped",
    "--local-dashed": "demo---local-dashed",
    "local-class": "demo-local-class",
    "--local-dashed-class": "demo---local-dashed-class",
    "local-space": "demo-local-space",
    "local-after-global": "demo-local-after-global",
    "scoped-vt": "demo-scoped-vt",
    "--": "demo---",
    "collision-ident": "demo-collision-ident",
    "--collision-ident": "demo---collision-ident",
  });

  for (const excluded of [
    "important",
    "root",
    "shared-vt",
    "global-in-pure",
    "theme",
    "group-dashed",
    "fade",
    "selector-only-dashed",
    "local-dashed",
    "local-dashed-class",
    "none",
    "auto",
    "match-element",
    "normal",
    "contain",
    "nearest",
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
  ]) {
    expect(styles).not.toHaveProperty(excluded);
  }
  expect(Object.keys(styles)).not.toContain("");

  expect({ ...globalWrappers }).toEqual({
    localTarget: "resolved-hero",
    importedComposed: "demo-shared-composed demo-shared-box",
    exportedVt: "exported-hero",
    "scoped-in-global": "demo-scoped-in-global",
  });

  for (const snippet of [
    "view-transition-name: demo-hero;",
    "view-transition-group: demo-card-group;",
    "view-transition-class: demo-card-class demo-fade-in !important;",
    "view-transition-name: none;",
    "view-transition-name: auto;",
    "view-transition-name: match-element;",
    "view-transition-group: normal;",
    "view-transition-group: contain;",
    "view-transition-group: nearest;",
    "view-transition-class: none;",
    "::view-transition-group(demo-hero)",
    "::view-transition-image-pair(demo-hero.demo-card-class)",
    "::view-transition-old(demo-hero)",
    "::view-transition-new(demo-selector-only)",
    "::view-transition-old(*.demo-card-class)",
    "color: var(--theme);",
    "view-transition-name: demo---theme;",
    "view-transition-group: demo---group-dashed;",
    "view-transition-class: demo---fade;",
    "::view-transition-old(*.demo---fade)",
    "::view-transition-old(demo---selector-only-dashed)",
    "::view-transition-old(demo-local-wrapped)",
    "::view-transition-old(demo---local-dashed)",
    "::view-transition-old(.demo-local-class)",
    "::view-transition-old(.demo---local-dashed-class)",
    "::view-transition-new(demo-local-space)",
    "::view-transition-old(global-in-pure .demo-local-after-global)",
    "view-transition-name: root;",
    "view-transition-class: shared-vt demo-scoped-vt;",
    "view-transition-name: demo-scoped-in-global;",
    "view-transition-class: raw-in-global;",
    "view-transition-name: demo---;",
    "::view-transition-old(demo---)",
    "::view-transition-old(*.demo---)",
    "view-transition-name: demo---collision-ident;",
    "animation-duration: 450ms;",
    "animation-name: none;",
    "::view-transition-old(rawHero)",
    "::view-transition-old(--rawDashed)",
    "::view-transition-old(.rawClass)",
    "::view-transition-old(rawWrapped)",
  ]) {
    expect(css).toContain(snippet);
  }
  expect(css).not.toContain("var(--demo-theme)");
  expect(css).not.toContain("var(demo---theme)");
  expect(css).not.toContain("--demo-theme");
});

it("should resolve local and imported @value / :import view-transition references", () => {
  expect(styles).toMatchObject({
    localChain: "resolved-hero",
    localDashed: "--resolved-dashed",
    importedHero: "demo-shared-hero",
    importedComposed: "demo-shared-composed demo-shared-box",
    importedDashed: "demo---shared-dashed",
  });
  expect(styles).not.toHaveProperty("resolved-hero");
  expect(styles).not.toHaveProperty("resolved-dashed");
  expect(styles).not.toHaveProperty("none");

  for (const snippet of [
    "view-transition-name: resolved-hero;",
    "view-transition-group: --resolved-dashed;",
    "view-transition-class: resolved-hero none;",
    "view-transition-class: cls-a cls-b;",
    "view-transition-class: hero;",
    "view-transition-name: demo-shared-hero;",
    "view-transition-class: demo---shared-dashed;",
    "::view-transition-old(demo-shared-hero)",
    "::view-transition-new(demo-shared-composed)",
    "::view-transition-old(*.demo-shared-hero)",
    "::view-transition-old(*.demo-shared-composed)",
    "::view-transition-old(*.demo---shared-dashed)",
    "::view-transition-old(.demo-shared-composed)",
    "::view-transition-old(demo-shared-composed)",
    "::view-transition-old(resolved-hero)",
    "::view-transition-old(*.resolved-hero)",
    "::view-transition-old(exported-hero)",
  ]) {
    expect(css).toContain(snippet);
  }
  for (const unreplaced of [
    "directHero",
    "importedHero",
    "importedComposed",
    "importedDashed",
    "exportedVt",
    "localTarget",
    "localChain",
    "localDashed",
    "--dashedAlias",
    "demo-resolved-hero",
    "--demo-resolved-dashed",
    "demo-shared-composed demo-shared-box",
    "demo-importedHero",
    "demo-importedComposed",
    "demo-none",
  ]) {
    expect(css).not.toContain(unreplaced);
  }
});

it("should gate view-transition names solely by customIdents", () => {
  expect(dashedOnly).toMatchObject({
    dashedVal: "--only-value-dashed",
  });
  for (const excluded of [
    "only-fade",
    "--only-fade",
    "only-dashed",
    "--only-dashed",
    "only-value-dashed",
    "raw-name",
  ]) {
    expect(dashedOnly).not.toHaveProperty(excluded);
  }

  expect(customOnly).toMatchObject({
    "only-custom": "demo-only-custom",
    "only-custom-class": "demo-only-custom-class",
    "--raw-dashed": "demo---raw-dashed",
    "--raw-dashed-class": "demo---raw-dashed-class",
  });
  expect(customOnly).not.toHaveProperty("raw-dashed");
  expect(customOnly).not.toHaveProperty("raw-dashed-class");

  expect(disabled["--vt"]).toBe("hero");
  expect(disabled.exportedVt).toBe("exported-hero");
  expect(disabled).not.toHaveProperty("raw-disabled");

  for (const snippet of [
    "view-transition-name: raw-name;",
    "view-transition-group: --only-value-dashed;",
    "view-transition-class: --only-fade;",
    "::view-transition-old(--only-dashed)",
    "::view-transition-old(*.--only-fade)",
    "::view-transition-old(raw-name.--only-fade)",
    "view-transition-name: demo---raw-dashed;",
    "view-transition-class: demo-only-custom-class;",
    "::view-transition-old(demo-only-custom)",
    "::view-transition-old(*.demo-only-custom-class)",
    "::view-transition-old(demo-only-custom.demo---raw-dashed-class)",
    "view-transition-name: hero;",
    "view-transition-group: exported-hero;",
    "view-transition-class: --raw-disabled;",
  ]) {
    expect(css).toContain(snippet);
  }
  expect(css).not.toContain("--demo-only-fade");
  expect(css).not.toContain("--demo-only-dashed");
  expect(css).not.toContain("demo---only-fade");
  expect(css).not.toContain("demo---only-dashed");
  expect(css).not.toContain("--vt");
  expect(css).not.toContain("--demo-only-value-dashed");
});
