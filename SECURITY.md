# Security Policy

## Supported Versions

Security fixes are released on the latest `0.x` minor release (and the latest major release once `1.0.0` is tagged).

## Reporting a Vulnerability

**Do not open a public GitHub issue for security vulnerabilities.**

Report vulnerabilities privately through GitHub Security Advisories:

- https://github.com/x-tangent-lab/cimple/security/advisories/new

Include as much of the following as you can:
- Affected component and version (`.cimple` parser/formatter, planner/pattern matcher, git diff handling, `machine` compilation/execution, or `cimple` CLI).
- Minimal reproduction configuration file, repository state, and command or Rust API invocation.
- Impact assessment (argument/option injection into `git`, command/template escaping bypass, path traversal in `dir`/`logs`/`results`/`fmt`, process-group escape or leak on timeout/signal cancellation, or panic/DoS on untrusted inputs).

## Response Timeline

- **Acknowledgement:** within 72 hours.
- **Triage & plan:** within 7 days.
- **Fix & coordinated disclosure:** we coordinate fix release and advisory publication with the reporter before publishing details.
