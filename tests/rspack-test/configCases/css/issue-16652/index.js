import * as css from "STYLE_UNDER_TEST";

globalThis.__keepCssAlive = css;

const devtools = [
  false,
  "source-map",
  "hidden-source-map",
  "nosources-source-map",
  "hidden-nosources-source-map",
  "inline-source-map",
  "inline-nosources-source-map"
];
const devtool = devtools[Math.floor(__STATS_I__ / 6)];

it(`should respect devtool=${devtool} in embedded CSS`, () => {
  const outputPath = __STATS__.children[__STATS_I__].outputPath;
  const bundle = __nodeFs.readFileSync(
    __nodePath.join(outputPath, `bundle${__STATS_I__}.js`),
    "utf-8"
  );
  // Match CSS comments, excluding the JavaScript bundle's own inline map.
  const maps = Array.from(
    bundle.matchAll(/\/\*# sourceMappingURL=data:application\/json(?:;charset=[^;,]+)?;base64,([A-Za-z0-9+/=]+)/g),
    ([, data]) => JSON.parse(__NodeBuffer.from(data, "base64").toString("utf-8"))
  );
  if (!devtool || !devtool.startsWith("inline-")) {
    expect(maps).toHaveLength(0);
    return;
  }

  const sourceFile = __STATS_I__ % 2 ? "style.less" : "style.css";
  const parentMap = maps.find(map => map.sources.some(source => source.includes(sourceFile)));
  expect(parentMap).toBeDefined();
  if (sourceFile === "style.css") {
    // Style inserts imports separately, while text and CSSStyleSheet concatenate them.
    const isStyle = Math.floor(__STATS_I__ / 2) % 3 === 1;
    expect((isStyle ? maps : [parentMap]).some(map =>
      map.sources.some(source => source.includes("imported.css"))
    )).toBe(true);
  }
  if (devtool.includes("nosources")) {
    for (const map of maps) expect(map.sourcesContent).toBeUndefined();
  } else {
    expect(parentMap.sourcesContent.some(source => source.includes("source-map-test-class"))).toBe(true);
  }
});
