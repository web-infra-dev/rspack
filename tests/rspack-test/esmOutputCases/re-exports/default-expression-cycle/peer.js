import snapshot, { value } from "entry";

export const early = [];
try {
  early.push(snapshot);
} catch (error) {
  early.push(error.name);
}
early.push(value);
