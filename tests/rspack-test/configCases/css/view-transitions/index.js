import * as styles from "./style.module.css";
import * as globalWrappers from "./global-wrappers.module.css";
import * as dashedOnly from "./dashed-only.module.css";
import * as customOnly from "./custom-only.module.css";

const fs = require("fs");
const path = require("path");

const readCss = () =>
  fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8");

it("should scope and export view-transition declarations and selectors in pure mode", () => {
  expect(styles.card).toBe("demo-card");
  expect(styles.hero).toBe("demo-hero");
  expect(styles["card-group"]).toBe("demo-card-group");
  expect(styles["card-class"]).toBe("demo-card-class");
  expect(styles["fade-in"]).toBe("demo-fade-in");
  expect(styles["selector-only"]).toBe("demo-selector-only");
  expect(styles).not.toHaveProperty("important");

  for (const keyword of [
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
    expect(styles).not.toHaveProperty(keyword);
  }

  const css = readCss();
  expect(css).toContain("view-transition-name: demo-hero;");
  expect(css).toContain("view-transition-group: demo-card-group;");
  expect(css).toContain(
    "view-transition-class: demo-card-class demo-fade-in !important;"
  );
  expect(css).toContain("view-transition-name: none;");
  expect(css).toContain("view-transition-name: auto;");
  expect(css).toContain("view-transition-name: match-element;");
  expect(css).toContain("view-transition-group: normal;");
  expect(css).toContain("view-transition-group: contain;");
  expect(css).toContain("view-transition-group: nearest;");
  expect(css).toContain("view-transition-class: none;");
  expect(css).toContain("::view-transition-group(demo-hero)");
  expect(css).toContain(
    "::view-transition-image-pair(demo-hero.demo-card-class)"
  );
  expect(css).toContain("::view-transition-old(demo-hero)");
  expect(css).toContain("::view-transition-new(demo-selector-only)");
  expect(css).toContain("::view-transition-old(*.demo-card-class)");
});

it("should scope dashed view-transition names without retargeting custom properties", () => {
  expect(styles.theme).toBe("--demo-theme");
  expect(styles["group-dashed"]).toBe("--demo-group-dashed");
  expect(styles.fade).toBe("--demo-fade");
  expect(styles["selector-only-dashed"]).toBe("--demo-selector-only-dashed");

  const css = readCss();
  expect(css).toContain("color: var(--theme);");
  expect(css).not.toContain("var(--demo-theme)");
  expect(css).toContain("view-transition-name: --demo-theme;");
  expect(css).toContain("view-transition-group: --demo-group-dashed;");
  expect(css).toContain("view-transition-class: --demo-fade;");
  expect(css).toContain("::view-transition-old(*.--demo-fade)");
  expect(css).toContain("::view-transition-old(--demo-selector-only-dashed)");
});

it("should preserve view-transition scoping inside :local wrappers and leave :global untouched", () => {
  expect(styles["local-wrapped"]).toBe("demo-local-wrapped");
  expect(styles["local-dashed"]).toBe("--demo-local-dashed");
  expect(styles["local-class"]).toBe("demo-local-class");
  expect(styles["local-dashed-class"]).toBe("--demo-local-dashed-class");
  expect(styles["local-space"]).toBe("demo-local-space");
  expect(styles["local-after-global"]).toBe("demo-local-after-global");
  expect(styles).not.toHaveProperty("global-in-pure");
  expect(Object.keys(globalWrappers)).toEqual([]);

  const css = readCss();
  expect(css).toContain("::view-transition-old(demo-local-wrapped)");
  expect(css).toContain("::view-transition-old(--demo-local-dashed)");
  expect(css).toContain("::view-transition-old(.demo-local-class)");
  expect(css).toContain("::view-transition-old(.--demo-local-dashed-class)");
  expect(css).toContain("::view-transition-new(demo-local-space)");
  expect(css).toContain(
    "::view-transition-old(global-in-pure .demo-local-after-global)"
  );

  expect(css).toContain("::view-transition-old(rawHero)");
  expect(css).toContain("::view-transition-old(--rawDashed)");
  expect(css).toContain("::view-transition-old(.rawClass)");
  expect(css).toContain("::view-transition-old(rawWrapped)");
});

it("should gate dashed and custom view-transition names independently", () => {
  expect(dashedOnly["only-fade"]).toBe("--demo-only-fade");
  expect(dashedOnly["only-dashed"]).toBe("--demo-only-dashed");
  expect(dashedOnly).not.toHaveProperty("raw-name");

  expect(customOnly["only-custom"]).toBe("demo-only-custom");
  expect(customOnly["only-custom-class"]).toBe("demo-only-custom-class");
  expect(customOnly).not.toHaveProperty("raw-dashed");

  const css = readCss();
  expect(css).toContain("view-transition-name: raw-name;");
  expect(css).toContain("view-transition-class: --demo-only-fade;");
  expect(css).toContain("::view-transition-old(--demo-only-dashed)");
  expect(css).toContain("::view-transition-old(*.--demo-only-fade)");

  expect(css).toContain("view-transition-name: --raw-dashed;");
  expect(css).toContain("view-transition-class: demo-only-custom-class;");
  expect(css).toContain("::view-transition-old(demo-only-custom)");
  expect(css).toContain("::view-transition-old(*.demo-only-custom-class)");
});
