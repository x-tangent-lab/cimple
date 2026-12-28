# Governance

## Maintainers and Decision Authority

`cimple` is maintained by `x-tangent-lab`. Maintainers own DSL and selection-model design, scope boundaries, JSON wire schema stability, security response, and releases.

## Contribution Mode

`cimple` operates in **`issues-only`** mode: source code is open and public issue reporting is welcome, while code changes are authored and merged exclusively by repository collaborators. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licensing

All crate sources, mock repository examples, scripts, and documentation in this repository are dual-licensed under **`MIT OR Apache-2.0`** ([LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)).

## Versioning and Deprecations

- `cimple` follows [Semantic Versioning 2.0.0](https://semver.org/).
- While in `0.x`, breaking API or `.cimple` syntax changes may occur across minor releases (`0.x` → `0.(x+1)`) and are called out explicitly in [CHANGELOG.md](CHANGELOG.md).
- Incompatible changes to the `Plan`, `Report`, `CheckReport`, or `Resolved` JSON wire formats increment `SCHEMA_VERSION` and update the Draft 2020-12 schemas emitted by `cimple schema`.
- Once `1.0.0` is released, breaking removals require at least one release carrying explicit deprecation warnings (`#[deprecated]`) and a migration note in [CHANGELOG.md](CHANGELOG.md).
- The supported Rust compiler floor (`rust-version`) is continuously verified in CI.
