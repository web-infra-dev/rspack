import * as defaultStyles from "./default.module.css";
import {
  overlay,
  modalRoot,
  spaceGlobal,
  localBtn,
  both,
  aliasOne,
  composedFromGlobal,
  nestedGlobal,
  importedAlias,
  "escaped:class" as escapedClass,
  "--dashed-global" as dashedGlobal,
} from "./auto.module.css";
import * as plainStyles from "./plain.css";
import * as globalStyles from "./global.css";
import * as pureStyles from "./pure.module.css";
import defaultImportStyles from "./default-import.module.css";
import * as camelOnlyStyles from "./camel-only.module.css";

const fs = require("fs");
const path = require("path");

it("should not export globals by default", () => {
  expect(defaultStyles.button).toBe("default.module__button");
  expect(Object.keys(defaultStyles)).toEqual(["button"]);
});

it("should export global classes and IDs in css/auto modules when exportGlobals is true", () => {
  expect(overlay).toBe("overlay");
  expect(modalRoot).toBe("modal-root");
  expect(spaceGlobal).toBe("space-global");
  expect(localBtn).toBe("auto.module__local-btn");
  expect(escapedClass).toBe("escaped:class");
  expect(dashedGlobal).toBe("--dashed-global");
  expect(both).toBe("auto.module__both both");
  expect(aliasOne).toBe("alias-one auto.module__aliasOne");
  expect(composedFromGlobal).toBe(
    "auto.module__composed-from-global shared-global"
  );
  expect(nestedGlobal).toBe("nested-global");
  expect(importedAlias).toBe("shared.module__shared-local");
});

it("should not export globals for plain css files under css/auto", () => {
  expect(Object.keys(plainStyles)).toEqual([]);
});

it("should export unscoped global classes and IDs in css/global mode", () => {
  expect(globalStyles["global-overlay"]).toBe("global-overlay");
  expect(globalStyles.globalOverlay).toBe("global-overlay");
  expect(globalStyles["global-modal"]).toBe("global-modal");
  expect(globalStyles.globalModal).toBe("global-modal");
  expect(globalStyles["scoped-button"]).toBe("global__scoped-button");
  expect(globalStyles.scopedButton).toBe("global__scoped-button");
  expect(globalStyles.outerGlobal).toBe("outer-global");
  expect(globalStyles.innerGlobal).toBe("inner-global");
});

it("should export globals in css/module pure mode", () => {
  expect(pureStyles["pure-local"]).toBe("pure.module__pure-local");
  expect(pureStyles["paired-global"]).toBe("paired-global");
  expect(pureStyles["ignored-global"]).toBe("ignored-global");
});

it("should respect namedExports: false and exportsConvention", () => {
  expect(defaultImportStyles["global-card"]).toBe("global-card");
  expect(defaultImportStyles.globalCard).toBe("global-card");
  expect(defaultImportStyles.localCard).toBe("default-import.module__local-card");

  expect(camelOnlyStyles.camelGlobal).toBe("camel-global");
  expect(camelOnlyStyles.camelLocal).toBe("camel-only.module__camel-local");
  expect(Object.keys(camelOnlyStyles)).toEqual(["camelGlobal", "camelLocal"]);
});

it("should keep global selectors unmodified and preserve unused global rules in css", () => {
  const css = fs.readFileSync(
    path.resolve(__dirname, `bundle${__STATS_I__}.css`),
    "utf-8"
  );

  expect(css).toContain(".overlay");
  expect(css).toContain("#modal-root");
  expect(css).toContain(".space-global");
  expect(css).toContain(".unused-global");
  expect(css).toContain(".global-overlay");
  expect(css).toContain("#global-modal");
  expect(css).toContain(".global__scoped-button");

  if (IS_PROD) {
    // Unused local selectors are removed by removeUnusedLocalIdents, while
    // unused global selectors must stay in the stylesheet.
    expect(css).not.toContain("unused-local");
  }
});
