import { a } from "./a.module.css";
import { eo } from "./exports-only.module.css";

const getStyles = () =>
  Array.from(document.getElementsByTagName("style")).map((s) => s.textContent);

it("should inject transitive exportType style dependencies while keeping class exports inlined", () => {
  const classes = a.split(" ");
  expect(classes).toHaveLength(2);
  expect(classes[0]).toContain("a");
  expect(classes[1]).toContain("base");

  const cStyles = getStyles().filter(
    (css) => css.includes(".global-in-c") && css.includes("color: green"),
  );
  expect(cStyles).toHaveLength(1);

  if (__STATS_I__ === 0) {
    const aFactory = String(
      __webpack_modules__[require.resolveWeak("./a.module.css")],
    );
    expect(aFactory).toMatch(
      /(?:__webpack_require__|__rspack_context\.r)\("\.\/c\.module\.css"\)/,
    );
    expect(aFactory).not.toContain("./b.module.css");
  }
});

it("should retain runtime require when an exportsOnly module composes an exportType style module", () => {
  const classes = eo.split(" ");
  expect(classes).toHaveLength(2);
  expect(classes[0]).toContain("eo");
  expect(classes[1]).toContain("eoStyle");

  const eoStyles = getStyles().filter((css) => css.includes("color: teal"));
  expect(eoStyles).toHaveLength(1);
});
