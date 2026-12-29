export const record = name => (globalThis.pureCommentCallee ||= []).push(name);
