# niri-ipc

Types and helpers for interfacing with the [niri](https://github.com/niri-wm/niri) Wayland compositor.

## Usage

How to connect to the socket (`$NIRI_SOCKET`), frame requests and replies, and read an event stream on its own socket is described in the crate documentation: [docs.rs/niri-ipc](https://docs.rs/niri-ipc), or the module docs at the top of [`src/lib.rs`](src/lib.rs).

## Backwards compatibility

This crate follows the niri version.
It is **not** API-stable in terms of the Rust semver.
In particular, expect new struct fields and enum variants to be added in patch version bumps.

Use an exact version requirement to avoid breaking changes:

```toml
[dependencies]
niri-ipc = "=26.4.0"
```
