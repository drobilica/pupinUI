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

The same loop on every machine and in every pupin repo (pupinOS, pupinUI, pupin-sdk, pupinRF, apt,
pupin-docs). The feature plan, the work queue and when to ask the owner are in pupin-docs
(`../pupin-docs/CLAUDE.md`, `docs/features.md`):

1. **Change.** Small, focused commits. Don't overexplain. No code comments unless truly
   necessary (a measured hardware fact, the reason for a workaround, `SAFETY:`), and then one
   line. Docs and commit messages stay short.
2. **Test.** Run the checks above; they must pass with no warnings.
3. **Device check** when the change touches hardware, boot, packaging or anything the user
   sees on the screen: deploy to the test device and confirm it works there. Stopping and
   starting apps on the test device needs no confirmation: it is a dev device.
4. **Independent review, once per feature.** When a feature is complete, one fresh subagent
   on the Fable model reviews the whole feature (`git diff` from where it started, uncommitted
   work included) for correctness, code best practices, maintainability (structure and names
   that read clearly without comments, so someone new ramps up quickly) and whether the task
   is actually done. Give it the goal and the diff, not your reasoning. Fix what is real and
   rerun the tests.
   Small fixes, docs and follow-ups to a reviewed feature get no review of their own.
   **Decisions** that come up along the way go to one fresh Fable subagent, given the question,
   options and constraints; its call stands. The owner is asked only for what needs their
   hands (hardware, reflash), public releases other than authorized automatic UI releases,
   secrets, deleting data or spending.
5. **Push.** When 2-4 pass, commit and push to `main` without asking, then report the commit
   hash and what changed. Do not push failing, unverified or experimental work.
   Network and git commands run under `timeout`.

Work happens on more than one computer. `git fetch` before starting and push finished work
promptly, so the other machine does not build on a stale tree.
