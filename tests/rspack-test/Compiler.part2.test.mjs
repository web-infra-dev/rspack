import { describeCompilerCases } from "./describeCompilerCases.mjs";

describeCompilerCases(import.meta.filename, [/^(?!native-watcher-[a-m])/]);
