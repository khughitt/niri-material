# niri-material

An unofficial fork of [niri](https://github.com/niri-wm/niri), the scrollable-tiling
Wayland compositor, that adds native **materials**: windows rendered as physical
glass slabs that refract, tint, and light up the desktop behind them.

![Two terminals as glass panes over blue dunes: clear on the left, tinted and blurred on the right](../docs/materials/img/dunes.webp)

This is a personal fork, not affiliated with or endorsed by the niri project. It
tracks niri releases (currently **v26.04**) and is permanent: the material system
is not headed upstream. Everything else is stock niri, so niri's own
[documentation](https://niri-wm.github.io/niri/) applies unchanged; its README is
[`README.md`](../README.md) at the repository root.

## What the fork adds

- **Glass material.** Refraction through a bevelled slab, attenuation tint,
  chromatic aberration, distortion, anisotropic and backdrop blur, roughness,
  noise, saturation, and iridescence. All of it is
  configured per material in KDL and assigned to windows through window rules.
- **Pane motion.** The slab flexes and ripples with niri's move, scroll, and
  resize springs, and settles back to rest exactly.
- **Ring of light.** A focused material window shows a ring of light under its
  glass face, with a beam running around it on focus. Turn niri's gradient
  `focus-ring` off for material windows so it does not draw a second ring.
- **Window signals.** `niri msg set-window-signal` / `pulse-window-signal` let a
  program mark a window (accent, attention, ping, done, error). The material
  answers with a ring pulse, ripple, flash, or sweep.
- **Workspace IPC.** The workspace's scrolling view position is exposed over IPC.
  These are two carried commits from upstream PR
  [#4147](https://github.com/niri-wm/niri/pull/4147).

```kdl
material "frost" {
    glass {
        thickness 20
        bevel 12
        attenuation-color "#dfe8ff"
        roughness 0.08
    }
}

window-rule {
    match app-id="^kitty$"
    material "frost"
    geometry-corner-radius 16
}
```

One preset ships in `/usr/share/niri/materials/` (`rainbow`), used with
`include "/usr/share/niri/materials/rainbow.kdl"`.

## Examples

The same desktop with different wallpapers and materials. Select an image for full
size.

| | |
| --- | --- |
| ![Two dark panes over wet leaves, the right one with a purple ring](../docs/materials/img/leaves.webp) | ![Three dark panes over frosted grass, with amber and pale rings](../docs/materials/img/frosted-grass.webp) |
| Clear dark glass beside a denser pane with a purple ring | Three panes, two with rings in different colours |
| ![Two green-black panes over ferns, the left one with a magenta ring](../docs/materials/img/fern.webp) | ![Two dark panes over snow and ivy leaves, with magenta and teal rings](../docs/materials/img/snow.webp) |
| Dark green tint with a magenta ring | Clear and near-opaque glass with magenta and teal rings |

## Documentation

- [Material configuration](../docs/materials/material-config.md): every parameter,
  presets, and window-rule validation.
- [Material signals](../docs/materials/signals.md): how a window signal reaches the
  glass, and the `response` blocks.
- [Window signal IPC](../docs/wiki/IPC.md#window-signals).
- [Material motion](../docs/materials/motion.md): the ring of light, jelly and tilt.
- [Shell remap](../docs/materials/shell-remap.md): matching a shell's layer surfaces
  to a material.
- [Render pipeline](../docs/materials/render-pipeline.md): the pass order the
  material draws in.
- [Glass optics](../docs/materials/glass-optics.md): what the glass shader computes.
- [Pipeline schema](../docs/materials/pipeline-schema.md): the glass pipeline as data.
- [Adding an optic](../docs/materials/adding-an-optic.md): the recipe for a new
  pipeline stage.
- [Performance](../docs/materials/performance.md): where the cost goes and the levers.
- [Captures](../docs/materials/captures.md) and
  [capture host setup](../docs/materials/capture-host-setup.md): measuring a run.
- [Upstream divergence](../docs/materials/upstream-divergence.md): every upstream
  file the fork touches, and how it is rebased onto a new niri release.

To tune materials live from a panel, with saved looks and per-wallpaper
adjustments, see [prism](https://github.com/khughitt/prism).

## Install

Arch Linux: `packaging/arch/PKGBUILD` builds the pinned release. It provides and
conflicts with `niri`.

```sh
git clone https://github.com/khughitt/niri-material.git
cd niri-material/packaging/arch
makepkg -si
```

Elsewhere, build it as you would niri (see niri's
[Getting Started](https://niri-wm.github.io/niri/Getting-Started.html)):
`cargo build --release`, and install `resources/materials/*.kdl` to
`/usr/share/niri/materials/` for the presets.

Branches: `materials-26.04` is the default and the one to build.
`patched-26.04` is niri v26.04 plus the carried IPC commits.

## Issues

Report material bugs here, not to niri. If a bug also happens on stock niri,
report it [upstream](https://github.com/niri-wm/niri/issues).

## License

GPL-3.0-or-later, as niri is; see [`LICENSE`](../LICENSE). niri is by Ivan
Molodetskikh and its contributors. The material system and the other
modifications listed in the upstream divergence document are by Keith Hughitt,
2026.
