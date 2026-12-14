import icon from "./icon.txt";

export function shared() {
  return icon.endsWith(".txt") ? "shared" : "missing";
}
