# Code style guide

Coding standards and conventions for the Rspack project.

## General principles

- **Consistency**: Follow existing patterns
- **Clarity**: Write readable code
- **Maintainability**: Consider future developers
- **Performance**: Be mindful of hot paths

## Rust code style

### Formatting

- Use `cargo fmt` (config in `rustfmt.toml`)
- **Indentation**: 2 spaces
- **Line length**: Prefer < 100 chars, up to 120 acceptable
- **Edition**: Rust 2024

### Naming conventions

- **Types**: `PascalCase` (e.g., `BannerPlugin`, `Compilation`)
- **Functions**: `snake_case` (e.g., `process_assets`)
- **Variables**: `snake_case` (e.g., `compilation`)
- **Constants**: `SCREAMING_SNAKE_CASE` (e.g., `MY_CONSTANT`)
- **Modules**: `snake_case` (e.g., `rspack_plugin_banner`)

### Code organization

**Imports:**

```rust
use std::{fmt::Debug, sync::LazyLock};
use regex::Regex;
use rspack_core::{Compilation, Plugin};
use rspack_error::Result;
```

**Module Structure:**

1. External imports
2. Internal imports
3. Type definitions
4. Constants
5. Helper functions
6. Plugin implementation
7. Hook implementations
8. Trait implementations

### Cloning

- Add `Clone` only for a concrete need, whether derived or manually implemented.
- If it copies underlying data, explain why in the type's documentation and PR description.
  Implementations that only clone `Arc` handles are exempt from this explanation.

### Error handling

- Use `rspack_error::Result<T>` for fallible operations
- Use `?` operator for error propagation
- Provide context in error messages

```rust
async fn process_assets(&self, compilation: &mut Compilation) -> Result<()> {
 let result = some_operation().await?;
 Ok(())
}
```

### Async code

- Prefer `async/await` over manual futures
- Use `BoxFuture` for trait object methods
- Avoid `block_on` in async contexts

### Static initialization

- Use `LazyLock` for lazy static initialization

```rust
use std::sync::LazyLock;
static MY_REGEX: LazyLock<Regex> = LazyLock::new(|| {
 Regex::new(r"pattern").expect("invalid regexp")
});
```

### String handling

- Use `cow_utils::CowUtils` to avoid unnecessary allocations
- Prefer `Cow<str>` over `String` when possible

```rust
use cow_utils::CowUtils;
let result = str.cow_replace("old", "new");
```

### Clippy

- Run `cargo clippy` before committing
- Address all warnings
- Configuration in `clippy.toml`

### Documentation

- Use `///` for public API documentation
- Include examples for complex functions
- Document error conditions
- Use `#[doc(hidden)]` for internal APIs

## TypeScript/JavaScript Code style

### TS/JS Formatting

- Run `pnpm run format:js`
- Use Rslint for linting
- **Indentation**: Tabs
- **Semicolons**: Use semicolons

### TS/JS Naming conventions

- **Types/Interfaces**: `PascalCase` (e.g., `RspackOptions`)
- **Classes**: `PascalCase` (e.g., `Compiler`)
- **Functions**: `camelCase` (e.g., `createCompiler`)
- **Variables**: `camelCase` (e.g., `compiler`)
- **Constants**: `SCREAMING_SNAKE_CASE` or `camelCase`
- **Files**: `camelCase.ts` or `PascalCase.ts` (match main export)

### TS/JS Code organization

**File Header** (for webpack-derived code):

```typescript
/**
 * Modified from https://github.com/webpack/webpack/blob/4b4ca3b/lib
 * MIT Licensed
 */
```

**Imports:**

```typescript
import util from 'node:util';
import type { Callback } from '@rspack/lite-tapable';
import { Compiler } from './Compiler';
```

**Type Definitions:**

- Use `type` for type aliases
- Use `interface` for object shapes
- Prefer `type` for unions/intersections
- Export types explicitly with `export type`

### TS/JS Error handling

- Use `throw new Error()` for errors
- Provide descriptive messages
- Include context

```typescript
if (isNil(options.context)) {
  throw new Error('options.context is required');
}
```

### TS/JS Async code

- Use `async/await` over promises
- Handle errors with try/catch
- Use `Promise.all` for parallel operations

### Comments

- Use `//` for single-line
- Use `/* */` for multi-line
- Use JSDoc for public APIs
- Explain "why" not "what"

## Testing

### Rust testing

- Follow [Adding tests](../AGENTS.md#adding-tests) to choose between JavaScript and Rust and decide where to put the test.
- Keep `#[test]` functions and `#[cfg(test)]` modules out of production source files.
- Use descriptive names: `test_<what>_<condition>_<expected>`
- Use `assert_eq!`, `assert!`, etc.

### JavaScript/TypeScript Testing

- Use descriptive names
- Group with `describe`
- Use `it` or `test` for cases
- Clean up after tests

## File organization

### Rust crates

```text
crates/rspack_plugin_xxx/
├── src/
│   ├── lib.rs
│   └── mod.rs
└── Cargo.toml
```

### TypeScript packages

```text
packages/xxx/
├── src/
│   ├── index.ts
│   └── Compiler.ts
├── dist/
├── package.json
└── tsconfig.json
```

## Performance considerations

- Avoid unnecessary allocations in hot paths
- Use `Cow<str>` when possible
- Prefer `&str` over `String` when ownership isn't needed
- Use appropriate data structures
- Profile before optimizing

## Common patterns to avoid

### Rust

- ❌ Don't use `str::to_lowercase` - use `CowUtils::cow_to_lowercase`
- ❌ Don't use `block_on` in async contexts
- ❌ Don't use `unwrap()` in production code

### TypeScript

- ❌ Don't use `any` type (use `unknown` or proper types)
- ❌ Don't ignore TypeScript errors
- ❌ Don't use `@ts-ignore` without good reason

## Tools

- **Rust formatting**: `cargo fmt`
- **Rust linting**: `cargo clippy`
- **TypeScript formatting**: `pnpm run format:js`
- **TypeScript linting**: Rslint
- **Type checking**: TypeScript compiler

## Resources

- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- [Rust Book](https://doc.rust-lang.org/book/)
- [TypeScript Handbook](https://www.typescriptlang.org/docs/handbook/intro.html)
