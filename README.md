<p align="center">
  <a name="pageframe"></a><img src=".github/assets/banner.png" alt="Pageframe" width="100%">
</p>

<p align="center">HTML and CSS for Rust desktop apps.</p>

<p align="center">
  <a href="#quick-start"><img src=".github/assets/quick-start.svg" alt="Quick start"></a>
  <a href="#adding-to-your-project"><img src=".github/assets/cargo.svg" alt="Cargo.toml setup"></a>
  <a href="https://github.com/RealWhyKnot/Pageframe/releases"><img src=".github/assets/releases.svg" alt="Releases"></a>
</p>

<p align="center">
  <a href="https://github.com/RealWhyKnot/Pageframe/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/RealWhyKnot/Pageframe?label=release&amp;style=flat-square&amp;labelColor=252529&amp;color=964731"></a>
  <a href="#license"><img alt="MIT / Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-533c39?style=flat-square&amp;labelColor=252529"></a>
</p>

Pageframe renders HTML and CSS natively. Handle events in Rust, or let your pages run their own JavaScript.

Pageframe is a fork of [Blitz](https://github.com/DioxusLabs/blitz) at [commit b6bb45c](https://github.com/DioxusLabs/blitz/commit/b6bb45c550a9490afa6c43468c77535c6d76856d).

> [!NOTE]
> Pageframe isn't on crates.io yet (`publish = false`). Use a [release tag](https://github.com/RealWhyKnot/Pageframe/releases) or a [local checkout](#adding-to-your-project) in your `Cargo.toml`.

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

Run the counter from the workspace root.

```sh
cargo run -p pageframe --example counter
```

For a larger example, try the [todo app](crates/pageframe/examples/todo) with `cargo run -p pageframe --example todo`.

## Engine overview

Pageframe pairs Stylo (CSS), Taffy (layout), Parley (text), [Boa](https://github.com/boa-dev/boa) (JavaScript and ES modules), and Vello via `pageframe-render` (GPU or CPU, with DirectWrite glyph rasterization on Windows). Live `<video>` and `<canvas>` frames reuse persistent GPU textures in `pageframe-render`.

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
| Windows  | Primary   | Tested locally, DirectWrite text, Media Foundation audio/video/Web Audio              |
| macOS    | Secondary | Not tested regularly; media elements use a stub backend                               |
| Linux    | Secondary | Not tested regularly; needs `pkg-config` and `libfontconfig1-dev`; stub media backend |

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
- `on_ipc_policy` controls which origins can call IPC (defaults to the initial page origin only).
- `on_navigation` controls link navigation (defaults to same-origin only).
- `take_events` yields title, cursor, clipboard, and navigation events for your window.

IPC and `emit` stay restricted to the initial origin even if `on_navigation` permits remote pages, unless `on_ipc_policy` explicitly allows another origin.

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
| `pageframe-paint`        | Painting via `pageframe-render`         |
| `pageframe-render`       | 2D traits, SVG, DirectWrite, and Vello  |
| `pageframe-script`       | Boa JS runtime, `fetch`, IPC, and media |
| `pageframe-shell`        | winit window shell                      |
| `pageframe-devtools`     | Chrome DevTools Protocol server         |
| `pageframe-traits`       | Shared traits and types                 |
| `pageframe-test-harness` | Headless UI and layout test harness     |
| `accesskit_xplat`        | Cross-platform AccessKit adapter        |
| `stylo_taffy`            | Stylo-to-Taffy style conversion         |
| `debug_timer`            | Internal timing helper                  |

## Adding to your project

Add `pageframe` to your `Cargo.toml` with the release tag you want. Pageframe ships its own copies of Parley, Vello and Stylo, so you don't need a `[patch]` table:

```toml
[dependencies]
pageframe = { git = "https://github.com/RealWhyKnot/Pageframe.git", tag = "v0.3.0" }
```

<details>
<summary>Use a local checkout at <code>../Pageframe</code></summary>

```toml
[dependencies]
pageframe = { path = "../Pageframe/crates/pageframe" }
```

</details>

**Build prerequisites** include Rust `1.99+` (`rust-toolchain.toml` pins `1.100.0`), Python 3 (for Stylo's build script), and a C toolchain. Windows needs Visual Studio C++ build tools with Windows SDK `10.0.26100+` and x64 DXC for `WGPU_DX12_COMPILER=dxc`. Linux needs `pkg-config` and `libfontconfig1-dev`. See [CONTRIBUTING.md](CONTRIBUTING.md) for full setup steps.

## Current limits

Core JS and DOM APIs work, though newer web APIs still have gaps. HTTPS requires a custom `NetProvider`, and audio/video playback is Windows-only.

## Versioning

Tagged releases follow [SemVer](https://semver.org) starting at `0.1.0` (before `1.0.0`, minor bumps allow breaking changes and patch bumps stay compatible). Run `just release-plan` to preview the next version and `just release -Apply` to bump `Cargo.toml` and tag a release. Nightly prereleases use `v<target>-beta.YYYYMMDD.N` tags, advancing the target version when commits include `!` or `BREAKING CHANGE:`.

## Links

[Report a bug](https://github.com/RealWhyKnot/Pageframe/issues/new) · [Security](.github/SECURITY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Dependency licenses](docs/licensing.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Vendored Stylo crates are MPL-2.0. See [docs/licensing.md](docs/licensing.md) and [NOTICE](NOTICE).
