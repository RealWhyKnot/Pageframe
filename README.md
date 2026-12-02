# Pageframe

<p align="center"><img src=".github/assets/banner.png" alt="Pageframe" width="100%"></p>

<p align="center">
  <a href="https://github.com/RealWhyKnot/Pageframe/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/RealWhyKnot/Pageframe/ci.yml?branch=main&amp;label=ci&amp;style=flat-square&amp;labelColor=121316"></a>
  <img alt="Windows (primary), macOS, and Linux" src="https://img.shields.io/badge/platform-windows%20(primary)%20%7C%20macos%20%7C%20linux-e27252?style=flat-square&amp;labelColor=121316">
  <a href="#license"><img alt="MIT / Apache-2.0" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-e27252?style=flat-square&amp;labelColor=121316"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="https://github.com/RealWhyKnot/Pageframe/issues/new">Report a bug</a> ·
  <a href="https://github.com/RealWhyKnot/Pageframe/releases">Releases</a> ·
  <a href=".github/SECURITY.md">Security</a>
</p>

Pageframe renders HTML and CSS natively in Rust desktop apps. You can drive the page from Rust handlers or load HTML/CSS/JS pages that run their own scripts.

Pageframe is early, isn't published on crates.io (`publish = false`), and has no tagged releases yet. For now, depend on it by Git commit `rev` or a local checkout path.

Pageframe forked [Blitz](https://github.com/DioxusLabs/blitz) at [commit b6bb45c](https://github.com/DioxusLabs/blitz/commit/b6bb45c550a9490afa6c43468c77535c6d76856d). Earlier history is in the Blitz repository.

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

Run the counter with `cargo run -p pageframe --example counter`. For a larger example, run `cargo run -p pageframe --example todo` or read the [to-do list source](crates/pageframe/examples/todo).

## How it works

Stylo computes CSS styles, Taffy runs layout, Parley handles text shaping and layout, [Boa](https://github.com/boa-dev/boa) runs JavaScript and ES modules, and Vello draws through `anyrender` on the GPU or CPU (using DirectWrite glyph rasterization via `anyrender_directwrite` on Windows). Live `<video>` and `<canvas>` frames reuse persistent GPU textures in `anyrender_vello` to avoid reallocating textures every frame.

Pageframe also supports:

- `fetch()` and `EventSource` over HTTP (supply your own `NetProvider` for HTTPS).
- Cookies and an `ipc` bridge so page scripts can talk to Rust.
- Canvas 2D and `OffscreenCanvas`, modal `<dialog>`, form controls, and clipboard access through the host.
- Audio, video, and Web Audio through Windows Media Foundation on Windows.
- An opt-in Chrome DevTools Protocol server for inspecting a running page.

Pages loaded over the network can't read local `file:` URLs. Pages loaded from a `file:` URL and pages built with `App` can.

## Platform support

| Platform | Status       | Notes                                                                                                                                     |
| -------- | ------------ | ----------------------------------------------------------------------------------------------------------------------------------------- |
| Windows  | Primary      | CI runs the full workspace test suite, DirectWrite renders text, and Windows Media Foundation plays `<video>`, `<audio>`, and Web Audio.  |
| macOS    | Builds in CI | Compiles workspace targets in CI. Media elements load with a stub backend and don't play.                                                 |
| Linux    | Builds in CI | Runs the repo gate and feature builds with `pkg-config` and `libfontconfig1-dev`. Media elements load with a stub backend and don't play. |

## Two ways to use it

`App` is for apps written in Rust. Your Rust handlers react to events and edit the DOM, and the page runs no scripts.

- `App::new(state, html)` takes your starting state and HTML. `App::from_file(state, path)` reads the page from disk and resolves relative links from its folder.
- `.stylesheet(css)` adds CSS after the page's own styles.
- `.asset(path, bytes)` serves a file the page links to, such as `app.css` or an image, from memory. Pair it with `include_bytes!` to embed assets in the binary.
- `.on(selector, kind, handler)` calls `handler(&mut state, &mut ui, &mut event)` when an event of that kind reaches an element matching `selector`. Events bubble, so clicking a `<span>` inside `#add` still runs the `#add` handler.
- `.on_start(f)` runs once after the page loads. `.title(..)` and `.size(..)` configure the window, and `.run()` opens it.

In a handler, `ui.select(selector)` returns a `Selection` of matching elements. Read them with `text`, `value`, `attr`, `checked`, and `has_class`, or change them with `set_text`, `set_html`, `set_attr`, `set_value`, `add_class`, `set_style`, `append`, and `remove`. `ui.instantiate("#row-template")` clones a `<template>`'s contents, and `find`, `closest`, `parent`, and `children` walk the tree. `ui.select("#chart").draw(|canvas| ..)` draws on a `<canvas>` from Rust.

`pageframe::host` is for pages that run their own JavaScript. `HostSession` loads a URL or an HTML string, runs its scripts, and takes input events from your window loop. `PageframeHost` wraps a `HostSession` around a window and renders it.

- `on_ipc` answers `ipc.invoke(channel, payload)` calls from the page, and `emit` sends events that the page hears with `ipc.on(channel, listener)`.
- `on_navigation` decides which links the page may follow. Without it, a session only follows links on the same origin.
- `take_events` returns title, cursor, clipboard, and navigation changes for your window to handle.

Scripts on the loaded page can call your IPC handlers. If the session can navigate to a remote site, check `session.url()` before acting on an IPC request.

## Features and DevTools

On `pageframe`, `gpu`, `svg`, and `accessibility` are enabled by default.

| Feature         | What it does                                                                            |
| --------------- | --------------------------------------------------------------------------------------- |
| `gpu`           | Draws windows with Vello on the GPU.                                                    |
| `svg`           | Renders inline `<svg>` and SVG images.                                                  |
| `accessibility` | Exposes the page to screen readers through AccessKit.                                   |
| `software`      | Draws windows on the CPU. Turn off `gpu` with `default-features = false` when using it. |

Use either `gpu` or `software` to open a window with `.run()`. `app.page(..)` works with both features off.

DevTools lives on `pageframe-shell` (not `pageframe`). Enable `devtools` on `pageframe-shell` to start a Chrome DevTools Protocol server on localhost, and `embedded-devtools-frontend` to serve the DevTools frontend from that server so any Chromium browser can open it. Set `PAGEFRAME_CDP_PORT` to a port number (for example `9222`, or `0` for a free port) to start the CDP server on launch.

## Testing your app

`app.page(width, height)` builds the page without opening a window. Wrap it in `pageframe-test-harness` to click, type, and inspect layout:

```rust
let mut harness = Harness::wrap(app.page(400, 300).expect("selectors are valid"));
harness.click("#add");
assert_eq!(harness.text_content("#count"), "1");
```

## Crates

| Crate                    | What it holds                                 |
| ------------------------ | --------------------------------------------- |
| `pageframe`              | The `App` and `host` APIs that apps use.      |
| `pageframe-dom`          | The DOM, styling, and layout.                 |
| `pageframe-html`         | The HTML parser.                              |
| `pageframe-paint`        | Paints a document through `anyrender`.        |
| `pageframe-script`       | JavaScript, `fetch`, IPC, and media, on Boa.  |
| `pageframe-shell`        | The winit window shell.                       |
| `pageframe-devtools`     | The Chrome DevTools Protocol server.          |
| `pageframe-traits`       | Types shared between the crates.              |
| `pageframe-test-harness` | Headless clicking, typing, and layout checks. |
| `anyrender_directwrite`  | DirectWrite text rasterization on Windows.    |
| `accesskit_xplat`        | Cross-platform AccessKit window adapter.      |
| `stylo_taffy`            | Converts Stylo styles to Taffy styles.        |
| `debug_timer`            | Internal timing helper.                       |

## Adding it to your project

Add `pageframe` and both patch tables to your workspace root `Cargo.toml`. Replace `PAGEFRAME_COMMIT` with the Pageframe commit SHA you want to pin in all five entries.

```toml
[dependencies]
pageframe = { git = "https://github.com/RealWhyKnot/Pageframe.git", rev = "PAGEFRAME_COMMIT" }

[patch.crates-io]
glifo = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_common = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
vello_cpu = { git = "https://github.com/DioxusLabs/vello", rev = "be500db2b3a9cb3613de0e2c43f9358635c1f309" }
parley = { git = "https://github.com/RealWhyKnot/Pageframe.git", rev = "PAGEFRAME_COMMIT" }
parley_engine = { git = "https://github.com/RealWhyKnot/Pageframe.git", rev = "PAGEFRAME_COMMIT" }

[patch."https://github.com/DioxusLabs/anyrender"]
anyrender_vello = { git = "https://github.com/RealWhyKnot/Pageframe.git", rev = "PAGEFRAME_COMMIT" }
anyrender_vello_cpu = { git = "https://github.com/RealWhyKnot/Pageframe.git", rev = "PAGEFRAME_COMMIT" }
```

Cargo reads `[patch.*]` tables from your workspace root. If you have a local `Pageframe` checkout next to your repo (`../Pageframe`), point the dependency and vendored patches at those local directories:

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

Pageframe requires Rust `1.99` or newer (`rust-version = "1.99"`), and `rust-toolchain.toml` pins `1.100.0` for contributors. You also need Python 3 for Stylo's build script, plus a C toolchain. On Windows, install the Visual Studio C++ build tools (CI also uses Windows SDK `10.0.26100` or newer with x64 DXC for `WGPU_DX12_COMPILER=dxc`). On Linux, install `pkg-config` and `libfontconfig1-dev`. See [CONTRIBUTING.md](CONTRIBUTING.md) for the full setup list.

## Current limits

Boa and Pageframe's DOM cover core JavaScript and web APIs, with gaps remaining in newer browser APIs. Loading HTTPS pages requires your own `NetProvider`, and audio or video playback only works on Windows.

## Versioning

Once tagged releases start, Pageframe follows [Semantic Versioning](https://semver.org) (`MAJOR.MINOR.PATCH`), starting at `0.1.0`.

Before `1.0.0`, Pageframe uses a minor bump (`0.1.0` to `0.2.0`) for breaking changes to the API or its behavior. Patch bumps (`0.1.0` to `0.1.1`) keep existing apps compatible.

From `1.0.0` on, a major bump breaks compatibility, a minor bump adds features without breaking existing code, and a patch bump fixes bugs.

Nightly prereleases use tags like `v0.2.0-beta.20261124.0`: the target next version, the date in `YYYYMMDD` form, and a daily counter. If a commit since the last release is marked breaking with `!` after its type (`feat!:`) or a `BREAKING CHANGE:` footer, the target version advances to the next breaking version.

## Links

- [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, test, and report bugs.
- [.github/SECURITY.md](.github/SECURITY.md) explains how to report a security problem.
- [CHANGELOG.md](CHANGELOG.md) lists changes by release.
- [docs/licensing.md](docs/licensing.md) covers dependency licenses.

## License

Pageframe is [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE). The vendored Stylo CSS crates are MPL-2.0.
See the [licensing guide](docs/licensing.md) for what to ship with your app and [NOTICE](NOTICE) for third-party credits.
