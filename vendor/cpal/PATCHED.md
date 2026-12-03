# Vendored cpal 0.18.2 (patched)

This is cpal 0.18.2 from crates.io, used through `[patch.crates-io]` in the workspace
`Cargo.toml`. Some files that only matter to cpal's own repository were left out.

The one change: upstream names its PulseAudio client `cpal-pulseaudio-<pid>`, so that is what
PulseAudio and PipeWire mixers show for MegaSIP. The patch adds
`cpal::set_pulseaudio_client_name`, which sets the name that hosts created afterwards use.
MegaSIP sets it to `MegaSIP <display name>` for the active account.

Every changed line is marked `MegaSIP patch` (`src/host/pulseaudio/mod.rs`, `src/lib.rs`).
Drop this copy once cpal can name the client itself.
