# Pageframe

<p align="center"><img src=".github/assets/banner.png" alt="Pageframe" width="100%"></p>

<p align="center">
  <a href="https://github.com/RealWhyKnot/Pageframe/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/RealWhyKnot/Pageframe/ci.yml?branch=main&amp;label=ci&amp;style=flat-square&amp;labelColor=121316"></a>
  <a href="https://github.com/RealWhyKnot/Pageframe/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/RealWhyKnot/Pageframe?label=release&amp;style=flat-square&amp;labelColor=121316&amp;color=e27252"></a>
  <img alt="Windows (primary), macOS, and Linux" src="https://img.shields.io/badge/platform-windows%20(primary)%20%7C%20macos%20%7C%20linux-e27252?style=flat-square&amp;labelColor=121316">
  <a href="#license"><img alt="MIT / Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-e27252?style=flat-square&amp;labelColor=121316"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="https://github.com/RealWhyKnot/Pageframe/releases">Releases</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="https://github.com/RealWhyKnot/Pageframe/issues/new">Report a bug</a> ·
  <a href=".github/SECURITY.md">Security</a>
</p>

Native HTML and CSS renderer for Rust desktop apps. Drive pages directly from Rust event handlers, or load HTML/CSS/JS pages that run their own scripts.

Pageframe is not on crates.io yet (`publish = false`), so depend on a [release tag](https://github.com/RealWhyKnot/Pageframe/releases) or local path. Forked from [Blitz](https://github.com/DioxusLabs/blitz) at [commit b6bb45c](https://github.com/DioxusLabs/blitz/commit/b6bb45c550a9490afa6c43468c77535c6d76856d).

## Quick start

```rust
use pageframe::{App, Error, EventKind};

const PAGE: &str = r#"
<button id="add">Add one</button>
<span id="count">0</span>
"#;

fn main() -> Result<(), Error> {
    App::new(0_u32, PAGE)
        .stylesheet("button { padding: 0.5rem 1rem; }")
        .on("#add", EventKind::Click, |count, ui, _| {
            *count += 1;
            ui.select("#count").set_text(&count.to_string());
        })
        .run()
}
```

Try it with `cargo run -p pageframe --example counter`, or run `cargo run -p pageframe --example todo` ([source](crates/pageframe/examples/todo)).

## Engine overview

Pageframe pairs Stylo (CSS), Taffy (layout), Parley (text), [Boa](https://github.com/boa-dev/boa) (JavaScript and ES modules), and Vello via `anyrender` (GPU or CPU, with DirectWrite glyph rasterization on Windows). Live `<video>` and `<canvas>` frames reuse persistent GPU textures in `anyrender_vello`.

Included APIs:

- `fetch()` and `EventSource` over HTTP (bring your own `NetProvider` for HTTPS)
- Cookies and an `ipc` bridge between page scripts and Rust
- Canvas 2D, `OffscreenCanvas`, modal `<dialog>`, form controls, and host clipboard access
- Audio, video, and Web Audio via Windows Media Foundation (Windows only)
- Opt-in Chrome DevTools Protocol server

Network-loaded pages can't read local `file:` URLs; `file:` pages and `App` pages can.

## Platform support

| Platform | Status    | Notes                                                                                 |
| -------- | --------- | ------------------------------------------------------------------------------------- |
| Windows  | Primary   | Full CI test suite, DirectWrite text, Media Foundation audio/video/Web Audio          |
| macOS    | CI builds | Workspace builds in CI; media elements use a stub backend                             |
| Linux    | CI builds | Repo gate and feature builds (`pkg-config`, `libfontconfig1-dev`); stub media backend |

## Usage modes

### Rust-driven (`App`)

No JS runs on the page; Rust handlers respond to events and mutate the DOM.

- `App::new(state, html)` or `App::from_file(state, path)` loads the page (resolving relative links from disk).
- `.stylesheet(css)` appends CSS; `.asset(path, bytes)` serves linked files from memory (pairs well with `include_bytes!`).
- `.on(selector, kind, handler)` runs `handler(&mut state, &mut ui, &mut event)` on matching events (events bubble).
- `.on_start(f)` runs once after the page loads; `.title(..)`, `.size(..)`, and `.run()` configure and open the window.

Inside handlers, `ui.select(selector)` returns a `Selection` with readers (`text`, `value`, `attr`, `checked`, `has_class`), mutators (`set_text`, `set_html`, `set_attr`, `set_value`, `add_class`, `set_style`, `append`, `remove`), tree helpers (`find`, `closest`, `parent`, `children`), `<template>` cloning (`ui.instantiate`), and Rust canvas drawing (`ui.select("#chart").draw(|canvas| ..)`).

### Scripted pages (`pageframe::host`)

`HostSession` loads a URL or HTML string, runs its JavaScript, and accepts input from your window loop; `PageframeHost` wraps it in a window.

- `on_ipc` handles `ipc.invoke(channel, payload)` from JS; `emit` pushes events to `ipc.on(channel, listener)`.
- `on_navigation` controls link navigation (defaults to same-origin only).
- `take_events` yields title, cursor, clipboard, and navigation events for your window.

Because page scripts can call IPC handlers, check `session.url()` before acting on requests if a session can visit remote sites.

## Features and DevTools

Default features on `pageframe`: `gpu`, `svg`, `accessibility`.

| Feature         | Purpose                                                         |
| --------------- | --------------------------------------------------------------- |
| `gpu`           | GPU rendering via Vello                                         |
| `svg`           | Inline `<svg>` and SVG images                                   |
| `accessibility` | Screen reader support via AccessKit                             |
| `software`      | CPU rendering (set `default-features = false` to disable `gpu`) |

`.run()` needs either `gpu` or `software`; `app.page(..)` works with both disabled.

DevTools lives on `pageframe-shell`: enable `devtools` for a localhost CDP server, plus `embedded-devtools-frontend` to serve the DevTools UI to any Chromium browser. Set `PAGEFRAME_CDP_PORT` (`9222`, or `0` for an ephemeral port) to start it on launch.

## Headless testing

`app.page(width, height)` builds a page without a window, and `pageframe-test-harness` drives clicks, typing, and layout checks:

```rust
let mut harness = Harness::wrap(app.page(400, 300).expect("selectors are valid"));
harness.click("#add");
assert_eq!(harness.text_content("#count"), "1");
```

## Workspace crates

| Crate                    | Role                                    |
| ------------------------ | --------------------------------------- |
| `pageframe`              | Public `App` and `host` APIs            |
| `pageframe-dom`          | DOM, styling, and layout                |
| `pageframe-html`         | HTML parser                             |
| `pageframe-paint`        | Painting via `anyrender`                |
| `pageframe-script`       | Boa JS runtime, `fetch`, IPC, and media |
| `pageframe-shell`        | winit window shell                      |
| `pageframe-devtools`     | Chrome DevTools Protocol server         |
| `pageframe-traits`       | Shared traits and types                 |
| `pageframe-test-harness` | Headless UI and layout test harness     |
| `anyrender_directwrite`  | Windows DirectWrite text rasterizer     |
| `accesskit_xplat`        | Cross-platform AccessKit adapter        |
| `stylo_taffy`            | Stylo-to-Taffy style conversion         |
| `debug_timer`            | Internal timing helper                  |

## Adding to your project

Add `pageframe` and both `[patch.*]` tables to your workspace root `Cargo.toml`, updating `tag = "v0.1.0"` in all five Pageframe entries to the release tag you want:

```toml
[dependencies]
pageframe = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.1.0" }

[patch.crates-io]
glifo = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_common = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_cpu = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
parley = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.1.0" }
parley_engine = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.1.0" }

[patch."https://github.com/DioxusLabs/anyrender"]
anyrender_vello = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.1.0" }
anyrender_vello_cpu = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.1.0" }
```

For a local sibling checkout (`../Pageframe`):

```toml
[dependencies]
pageframe = { path = "../Pageframe/crates/pageframe" }

[patch.crates-io]
glifo = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_common = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_cpu = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
parley = { path = "../Pageframe/vendor/parley" }
parley_engine = { path = "../Pageframe/vendor/parley_engine" }

[patch."https://github.com/DioxusLabs/anyrender"]
anyrender_vello = { path = "../Pageframe/vendor/anyrender_vello" }
anyrender_vello_cpu = { path = "../Pageframe/vendor/anyrender_vello_cpu" }
```

Build prerequisites: Rust `1.99+` (`rust-toolchain.toml` pins `1.100.0`), Python 3 (for Stylo's build script), and a C toolchain. Windows needs Visual Studio C++ build tools (CI uses Windows SDK `10.0.26100+` with x64 DXC for `WGPU_DX12_COMPILER=dxc`). Linux needs `pkg-config` and `libfontconfig1-dev`. See [CONTRIBUTING.md](CONTRIBUTING.md) for full setup steps.

## Current limits

Core JS and DOM APIs work, though newer web APIs still have gaps. HTTPS requires a custom `NetProvider`, and audio/video playback is Windows-only.

## Versioning

Tagged releases follow [SemVer](https://semver.org) starting at `0.1.0` (before `1.0.0`, minor bumps allow breaking changes and patch bumps stay compatible). Run `just release-plan` to preview the next version and `just release -Apply` to bump `Cargo.toml` and tag a release. Nightly prereleases use `v<target>-beta.YYYYMMDD.N` tags, advancing the target version when commits include `!` or `BREAKING CHANGE:`.

## Links

- [CONTRIBUTING.md](CONTRIBUTING.md) (building, testing, bug reports)
- [.github/SECURITY.md](.github/SECURITY.md) (security reports)
- [CHANGELOG.md](CHANGELOG.md) (release history)
- [docs/licensing.md](docs/licensing.md) (dependency licenses)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Vendored Stylo crates are MPL-2.0. See [docs/licensing.md](docs/licensing.md) and [NOTICE](NOTICE).
