# Security Policy

## Reporting a Vulnerability

Please do **not** report security vulnerabilities through public GitHub issues, pull requests, or discussions.

Report vulnerabilities privately using **GitHub Private Vulnerability Reporting**:

1. Open the repository's **Security** tab at `https://github.com/cybersader/retakeforge/security`.
2. Select **Advisories** and click **Report a vulnerability**.
3. Include a clear description of the issue, steps to reproduce, affected version or commit, and potential impact.

If GitHub Private Vulnerability Reporting is temporarily unavailable, open a minimal GitHub issue asking for a private contact channel without posting exploit details or proof-of-concept payloads.

## Supported Versions

RetakeForge is currently in alpha (`0.1.0-alpha.*`). Security fixes target the latest alpha release and the `main` branch.

## Scope

We are especially interested in reports affecting:

- Update signature verification, manifest validation, and redirect or origin checks in `src-tauri/src/updater/`.
- End-to-end encryption, key handling, device pairing, access revocation, and mailbox or peer transfer boundaries in `src-tauri/src/remote_share/`.
- Private Library display isolation, window security, and Tauri IPC capability boundaries.
- Local RTMP ingest, Direct Capture subprocess handling, and FFmpeg/file-path handling.
- Accidental disclosure of user media, personal file paths, or credentials in logs or crash records.

## Response Expectations

This is an independent open-source project maintained on a best-effort schedule. We aim to acknowledge private reports within 7 days and coordinate disclosure once a fix is ready.
