const record = name => (globalThis.pureCommentCallee ||= []).push(name);
const object = { run: () => record("member") };
(/* @__PURE__ */ object.run)();
