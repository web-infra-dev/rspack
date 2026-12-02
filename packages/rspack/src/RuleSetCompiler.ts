export interface RuleSetLoaderMetadata {
  codeFilter?: string | RegExp;
  parallel?: boolean | { maxWorkers?: number };
}

class RuleSetCompiler {
  references: Map<string, any>;
  metadata: Map<string, RuleSetLoaderMetadata>;
  constructor() {
    this.references = new Map();
    this.metadata = new Map();
  }
}

export { RuleSetCompiler };
