# Rspack

Rspack is a Rust-based JavaScript bundler with a webpack-compatible API.

## Build and validation

Before testing changed code, build the artifacts those tests consume using the [development commands](.agents/DEVELOPMENT.md#build).

## Adding tests

- **Rust:** Do not add new Rust tests in ordinary changes. New cases belong in dedicated test crates; do not add inline `#[test]` functions or crate-local unit tests.
- **Core unit tests:** Use `packages/rspack/tests/**/*.test.ts` to test the behavior of a single function in isolation.
- **CLI tests:** Add tests under `packages/rspack-cli/tests/` for behavior implemented by `@rspack/cli`, such as command handling and option parsing.
- **JavaScript integration tests:** Add cases under `tests/rspack-test/{type}Cases/`.
  - Prefer `configCases`, `normalCases`, `watchCases`, `hotCases`, `cacheCases`, or another existing harness suited to the behavior under test.
  - Use `compilerCases` only when no other existing harness can cover the scenario **and** the test requires full control over the compiler lifecycle. Accessing `Compiler` or `Compilation` through plugin hooks alone does not justify using `compilerCases`.
  - Reuse existing runners. Do not add top-level or suite-level `test.js` runners. Harness-required files inside a case, such as `hookCases/**/test.js`, are allowed.

## Pull requests

- Follow [.github/PULL_REQUEST_TEMPLATE.md](.github/PULL_REQUEST_TEMPLATE.md).
- When updating docs, keep the English and Chinese versions in sync.

## References

- [Concurrency](.agents/ARCHITECTURE.md#parallel-processing): read before changing parallel execution or task scheduling.
- [Cache and Incremental](.agents/CACHE_AND_INCREMENTAL.md): read before changing either cache backend or shared cache dependencies.
- [Rspack Sources](.agents/RSPACK_SOURCES.md): read before changing or heavily using `crates/rspack_sources`.
- [Binding](.agents/BINDING.md): read when changing Rust/JavaScript ownership, lifetimes, or hook bridging.
- [Rust cloning](.agents/CODE_STYLE.md#cloning) and [error handling](.agents/CODE_STYLE.md#error-handling): read the relevant rules before adding `Clone` implementations or changing Rust error handling.
- [Architecture](.agents/ARCHITECTURE.md) and [project layout](website/docs/en/contribute/development/project.md): compilation flow and subsystem locations.
- [API design](.agents/API_DESIGN.md): public contracts and webpack compatibility.
- [Code style](.agents/CODE_STYLE.md), [common patterns](.agents/COMMON_PATTERNS.md), and [glossary](.agents/GLOSSARY.md): conventions and terminology.
- [Testing](website/docs/en/contribute/development/testing.mdx) and [debugging](website/docs/en/contribute/development/debugging.mdx): harness and debugger details.
