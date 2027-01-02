import * as config from "./config";
import data from "./data.json";

it("should keep the export read by an optional member when it is destructured", () => {
  const { host, port } = config?.server;
  expect([host, port]).toEqual(["localhost", 80]);

  const { length } = data.server?.host;
  expect(length).toBe(9);
});
