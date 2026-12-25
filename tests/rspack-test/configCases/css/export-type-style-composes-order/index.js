import { first, second } from "./main.module.css";
import { cycleA } from "./cycle-a.module.css";
import { cycleB } from "./cycle-b.module.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map(
    style => style.textContent
  );

const uniqueStyleIndex = (styles, needle) => {
  expect(styles.filter(css => css.includes(needle))).toHaveLength(1);
  return styles.findIndex(css => css.includes(needle));
};

it("should inject composed and ICSS-imported styles in cascade order before the importer", () => {
  expect(first).toBe("first y js-token");
  expect(second).toBe("second x y first y js-token");
  expect(globalThis.__styleComposesJsEval).toBe(1);

  const styles = getStyles();
  const importedIndex = uniqueStyleIndex(styles, "color: purple");
  const xIndex = uniqueStyleIndex(styles, "color: red");
  const yIndex = uniqueStyleIndex(styles, "color: blue");
  const varsIndex = uniqueStyleIndex(styles, "rgb(1, 2, 3)");
  const mainIndex = uniqueStyleIndex(styles, "color: green");

  expect(importedIndex).toBeLessThan(xIndex);
  expect(xIndex).toBeLessThan(yIndex);
  expect(yIndex).toBeLessThan(mainIndex);
  expect(varsIndex).toBeLessThan(mainIndex);
});

it("should preserve composed exports across a two-file var/composes cycle", () => {
  expect(cycleA).toBe("cycleA");
  expect(cycleB).toBe("cycleB cycleA");

  const styles = getStyles();
  expect(styles.filter(css => css.includes("--cycle-accent"))).toHaveLength(2);
  const cycleAIndex = uniqueStyleIndex(styles, "var(--cycle-accent)");
  const cycleBIndex = uniqueStyleIndex(styles, "rgb(4, 5, 6)");
  expect(cycleBIndex).toBeLessThan(cycleAIndex);
});
