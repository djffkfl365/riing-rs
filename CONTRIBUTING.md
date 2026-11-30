# Contributing

Thanks for helping. A few things are different from most projects here.

## Hardware we can test

The maintainer owns one TT RGB Plus G3 hub (`264a:1fa5`) with three Pure
Plus 12 RGB fans. Everything else in `riingctl models` (Pure Plus 14
included) is untested, and other controllers (Riing Trio, Riing Quad, TT
Sync, power supplies, LCD coolers) are not supported yet.

So device support grows with people who own the device:

1. Open a **Device support** issue with the details it asks for
   (`lsusb`, `riingctl status`, ideally a USB capture from Thermaltake's
   software on Windows).
2. Code is written, by you or by us, on a branch.
3. You run it on your hardware and post what you saw.
4. The model is marked tested in `src/device.rs` and the README only
   after that.

Until then you can try a fan on a G3 hub with a generic model, e.g.
`model = "generic-fan:12"` in the config, and tell us what happens.

## Pull requests

Fill in the PR template. For anything that talks to a device, a hardware
test is required: say what you ran and paste `riingctl status`. The one
exception is support for a device nobody can test yet: it can be merged
marked "untested", and only when it cannot affect devices that work
today.

Two rules are checked in review, not by tests:

- **Never send `32 53`** (save to the hub's flash) or any command not
  documented in `docs/design/0002-protocol.md`. A mistake there can
  change the hub for good.
- **No path may leave fans stopped or slower than configured** without
  the user asking for it (see `exit_speed`, `fail_speed` in
  `docs/design/0005-riingd.md`).

Before pushing:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Tests run without hardware (`src/sim.rs` has a fake hub). Bigger
changes start with a short design note in `docs/design/`, like the
existing ones. Add a line under "Unreleased" in `CHANGELOG.md`.

## Releases (maintainer)

Rename "Unreleased" in `CHANGELOG.md` to `## [X.Y.Z] - date`, set the
same version in `Cargo.toml`, push, then push the tag `vX.Y.Z`. The
release workflow refuses a tag that does not match `Cargo.toml` or has
no changelog section.

## AI-written code

This project is written with Claude Code (see the README). AI-assisted
contributions are welcome under the same rules: you are responsible for
the change, and device code needs a real hardware test.

## License

By contributing you agree that your work is licensed under
GPL-3.0-or-later, like the rest of the project.
