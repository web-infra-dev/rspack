import * as styles from "./styles.module.css";
// Copied from webpack/test/configCases/css/reexport.
import * as cyclical from "./cyclical.module.css";

it("should preserve static exports while expanding same-file compositions", () => {
  expect(styles.externalOnly).toBe("externalOnly css-token");
  expect(cyclical["class-with-composes-nested"]).toBe("class-with-composes-nested");
  expect(cyclical.value).toBeUndefined();
  expect(styles.selfFirst).toBe("selfFirst css-token");
  expect(styles.externalFirst).toBe("externalFirst css-token");
  expect(styles.indirect).toBe("indirect selfFirst css-token");
  expect(styles.cycleA).toBe("cycleA cycleB css-other css-token");
  expect(styles.cycleB).toBe("cycleB cycleA css-token css-other");
  expect(styles.withCss).toBe("withCss externalCss");
});

if (process.env.EXPORT_TYPE === "style") {
  it("should evaluate external CSS modules referenced alongside self-composition", () => {
    const css = [...document.getElementsByTagName("style")]
      .map(style => style.textContent)
      .join("\n");
    expect(css).toContain("color: rebeccapurple");
  });
}
