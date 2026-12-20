import snapshot from "property-entry";

export let early;
try {
  early = snapshot;
} catch (error) {
  early = error.name;
}
