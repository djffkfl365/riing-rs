## What and why

<!-- One or two sentences. Link the issue: "Fixes #123". -->

## Hardware test

The maintainer can only test a G3 hub with Pure Plus 12 fans. Changes to
device code need a run on real hardware; support for a device nobody can
test yet is merged only marked "untested" (see CONTRIBUTING.md).

- Hardware: <!-- controller, fans, ports used -->
- `riingctl status` (firmware shows here):

```
paste here
```

- [ ] Tested on the hardware above (say what you ran and what you saw)
- [ ] Fan speed set and read back (`riingctl fan`, then `riingctl status`)
- [ ] Lighting (if touched)
- [ ] Unplug / replug while riingd runs (if worker or transport code changed)
- [ ] Not applicable: no device code changed

## Checklist

- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass
- [ ] Nothing sends `32 53` (save to the hub's flash) or other commands not in docs/design/0002
- [ ] No path leaves fans stopped or slower than configured without the user asking
- [ ] Docs updated (README, docs/design, CHANGELOG under "Unreleased")
