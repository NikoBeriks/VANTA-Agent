# Contributing to VANTA Agent

Thank you for your interest in contributing to VANTA Agent!

## Development Setup

1. Ensure you have **Windows 11 x64**, **Node.js 22+**, **Rust (`x86_64-pc-windows-msvc`)**, and **Visual Studio Build Tools (C++)**.
2. Clone the repository and install dependencies:
   ```powershell
   npm.cmd ci
   ```
3. Verify your local environment builds and passes tests:
   ```powershell
   npm.cmd run build
   cargo test --locked --manifest-path src-tauri/Cargo.toml
   ```

## Pull Request Guidelines

- Keep changes focused and well-tested.
- Do not commit secrets, API keys, `.env` files, or local user paths.
- Ensure `npm run build` and `cargo test --locked` pass before opening a PR.
- All contributions are licensed under the **Apache License 2.0** (see [LICENSE](LICENSE)).

## Reporting Issues

Please open a GitHub Issue with:
- Windows version and VANTA Agent version
- Steps to reproduce
- Expected vs. actual behavior
- Relevant logs (redacted of any API keys or personal paths)
