# Contributing to `cimple`

## Contribution Mode: Issues Only

`cimple` is **open source, not open contribution**.

- **Welcome:** bug reports, edge-case reproductions, security reports (via [SECURITY.md](SECURITY.md)), and scoped feature proposals filed through [GitHub Issues](https://github.com/x-tangent-lab/cimple/issues).
- **Not accepted:** external pull requests. Pull request creation is restricted to repository collaborators in GitHub settings so changes stay small, consistent, and tightly reviewed.

You are always free to fork and modify `cimple` under the terms of `MIT OR Apache-2.0`.

## Filing a High-Signal Issue

Use the structured issue templates under `.github/ISSUE_TEMPLATE/`:

1. **Bug reports:** include the exact version, OS/toolchain, minimal `.cimple`/TOML/JSON description, changed file list or git commit state, command or Rust code invocation, actual output, and expected behavior.
2. **Feature requests:** describe the concrete selective-CI planning, DAG, or execution problem that cannot be expressed cleanly today and why it belongs inside `cimple`'s language-agnostic, host-agnostic scope.
3. **Security bugs:** never file a public issue; follow [SECURITY.md](SECURITY.md).
