import { values } from "./values";

it("concatenates each active import once across a large list of repeated references", () => {
  const expected = Array.from({ length: 80 }, (_, i) => i);
  expect(values).toEqual([
    ...expected.flatMap(i => [i, i]),
    ...expected.toReversed()
  ]);

  const group = __STATS__.modules.find(module =>
    module.modules?.some(nested => nested.name === "./values.js")
  );
  const leaves = group.modules
    .map(module => module.name)
    .filter(name => name.startsWith("./leaf-"));
  expect(leaves.sort()).toEqual(expected.map(i => `./leaf-${i}.js`).sort());
});
