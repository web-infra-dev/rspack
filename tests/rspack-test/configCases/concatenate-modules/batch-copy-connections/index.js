import values from "./routes";

it("keeps each route's external connections after concatenation", () => {
  // Every route sums the values 0 through 63 twice, then adds its own index.
  expect(values).toEqual(Array.from({ length: 32 }, (_, i) => 63 * 64 + i));
});
