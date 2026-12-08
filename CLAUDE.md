# pupinUI

The home screen, Settings and terminal for pupinOS, in Rust, drawing straight to the
framebuffer. Shipped as the `pupinui` Debian package through drobilica.com/apt.

## Checks

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
tests/publish-release.sh
./deploy.sh   # device check over ADB, or SSH to $PUPINUI_HOST / the git-ignored `.pupinui-host`
```

If no device address is set, ask the owner for it; never put it in the repo.

Releases: an intentional version bump in `Cargo.toml` (with updated `Cargo.lock`) authorizes
publication. Green main CI publishes each new version once as a `vX.Y.Z` release; apt picks it up.
Helpers under `/usr/lib/pupinos/` belong to the pupinOS repo.

## How changes are made

Follow the shared workflow and owner approval rules in [pupin-docs/CLAUDE.md](../pupin-docs/CLAUDE.md).
The work queue is in [pupin-docs/docs/features.md](../pupin-docs/docs/features.md).
