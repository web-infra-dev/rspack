import { describeCompilerCases } from "./describeCompilerCases.mjs";

describeCompilerCases(import.meta.filename, [
  /^[a-m]/,
  /^native-watcher-[a-m]/,
]);
