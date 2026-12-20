<!-- Third-party plugins go to the marketplace repository, not here. Security fixes: see SECURITY.md first. -->

## What and why

<!-- What this changes and the reason. Link the issue: "Closes #123". -->

## How it was tested

<!-- Commands run, tests added, screenshots for UI changes (light and dark, en and zh where relevant). -->

## Checklist

- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test --all` pass
- [ ] `cd web && npm run build && npm test` pass (if the web app changed)
- [ ] User-facing text is in both English and Chinese
- [ ] Kernel API, permission, event or manifest changes follow RFC 0001 and are described above
- [ ] No keys, tokens, account data, server names or personal details in code, tests, fixtures or screenshots
- [ ] CHANGELOG.md updated under *Unreleased* (if user-visible)
- [ ] Every commit is signed off (`git commit -s`, [DCO](https://developercertificate.org/)); I can submit this under
      the licence of the directories it touches (AGPL-3.0-only core, Apache-2.0 SDK; see docs/licensing.md)
