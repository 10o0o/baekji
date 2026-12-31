# Security Policy

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues.

Instead, report them privately via GitHub's **Private Vulnerability Reporting**:
1. Open the **Security** tab of `10o0o/baekji`.
2. Click **Report a vulnerability** (or visit `https://github.com/10o0o/baekji/security/advisories/new`).

Please include reproduction steps, affected OS/version (`baekji --version`), and impact.

## Scope

Security-relevant areas include:
- OS sandbox escapes (`bwrap`, `Landlock`, macOS `Seatbelt`)
- Secret or credential exposure (`.env*`, `~/.config/baekji/auth.json`, tool output redaction)
- Approval-gate bypasses or unintended command execution
- Release artifact or `install.sh` integrity issues
