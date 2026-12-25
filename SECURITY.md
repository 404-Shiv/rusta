# Security Policy

## Reporting a Vulnerability

If you find a security issue in **RUSTA** (for example, path traversal, unsafe CSV handling, or localhost dashboard server exposure), please report it privately through a GitHub Security Advisory instead of opening a public issue with exploit details.

## Local Server Guidance

- `rusta serve` binds to `127.0.0.1` by default — keep it bound to loopback when inspecting private or sensitive CSV datasets.
- Do not commit sensitive personal or production CSV files to public repositories.
