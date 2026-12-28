/** @type {import("@rspack/core").LoaderDefinition} */
export default function (content, map) {
  this.callback(null, content, map);
}
