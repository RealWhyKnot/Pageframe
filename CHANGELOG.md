# Changelog

Changes to Pageframe, newest first, in the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format. Versions follow [Semantic Versioning](https://semver.org): releases are tagged `vX.Y.Z` and nightly betas `vX.Y.Z-beta.YYYYMMDD.N`. Before `1.0.0`, a minor bump means a breaking change. Entries come from commit subjects on `main` and move under a version heading when it's released. Blitz's own history is in its [repository](https://github.com/DioxusLabs/blitz).

## Unreleased

### Added

- **paint:** Add -webkit-text-stroke (62d324a)
- **svg:** Draw masks, clips and patterns (140a18b)
- **dom:** Light the thumb on hover and press (0a603e9)
- **dom:** Style bars by ::-webkit-scrollbar (e540991)
- **dom:** Style scrollbar buttons and states (651af1a)
- **dom:** Give pages their own scrollbars (51090c0)
- **paint:** Give dark windows a dark canvas (e0fdd76)
- **dom:** Draw soft hyphens like Chrome (3449af6)
- **dom:** Lay out subgrids like Chrome (24e2735)
- **dom:** Scroll textareas like Chrome (7ba2f96)
- **dom:** Scroll while holding and selecting (bbf96c1)
- **dom:** Scroll with the keyboard (0b2b038)
- Report every scroll like Chrome (9b61354)
- **script:** Report focus moved by scripts (70eb8bd)
- **dom:** Step numbers and radios with arrows (1262d22)
- **dom:** Report changes of text fields (e2a6452)
- **dom:** Move by word like Chrome (ade1f4d)
- **host:** Lock ipc to initial origin (a685e70)

### Changed

- **paint:** Split render into submodules (5c42a6a)
- Skip no-op redraws and align rAF (6dc79f5)
- Speed up video blits and blurs (bee153a)
- **paint:** Skip work for unseen content (7922de5)
- **dom:** Skip far rows in long lists (109b343)
- **render:** Cache blit binds and pipelines (1a9006c)
- **media:** Decode video directly via nv12 (9f13d16)
- **dom:** Match inline spacers directly (7660eaa)
- **dom:** Split word dots in own pass (93c49ba)
- **deps:** Bump mimalloc from 0.1.52 to 3.7.3 (4461c33)

### Fixed

- Reuse decoder across rapid seeks (7b77910)
- **text:** Pick the symbol fonts chrome uses (af034b3)
- **dom:** Honor list type attributes (3247fa5)
- Match chrome form controls (a97f6b5)
- **paint:** Keep gradient stops in order (b27ddd9)
- **dom:** Share svg definitions (dfd736d)
- **media:** Stop runaway reads on close (a0fef72)
- **paint:** Snap drawn backgrounds to pixels (e8ebbe1)
- **paint:** Stack inset shadows in order (07c28e4)
- **dom:** Keep control overflow inside (946a28f)
- **dom:** Break lines after painted spans (3530635)
- **dom:** Scroll to where boxes are moved (bb4f173)
- **dom:** Place and scroll floats in text (3eb865e)
- **dom:** Shorten bars beside resize handles (bcbcacb)
- **dom:** Leave Alt and Win keys to the system (fdf813e)
- **dom:** Clear floats at line breaks (3b401ee)
- **dom:** Put rtl frame bars on the left (e9977b9)
- **dom:** Build without floats cleanly (6fa7432)
- Override domutils to patched 4.1.x (5cd2b26)
- **dom:** Scroll rtl pages to the left (16c3d44)

---

## [v0.5.0](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.5.0) - 2026-12-19

### Breaking

- Reserve and paint scrollbars (aa54e7b)

---

## [v0.4.0](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.4.0) - 2026-12-19

### Breaking

- **deps:** Move to usvg 0.51 and winit beta 5 (107d49b)

### Added

- Let apps thread style calculation (9de53ab)
- **script:** Fill in navigator and overlay (055b5c7)
- **script:** Add import.meta url and resolve (6888ba4)
- **script:** Add a switch to mute audio (1eadc2f)

### Changed

- **shell:** Retry busy frames sooner (bc54457)
- **render:** Speed up rounded corners (a7402db)
- **dom:** Reuse parsed icons and id lookups (8897cf0)
- **dom:** Keep row layouts on reflow (e7742f0)
- **dom:** Skip counter recount on plain restyles (91ebba5)
- **dom:** Skip counter recount on text edits (5855a24)
- **dom:** Keep cached sizes across sizing modes (c4b7718)
- **dom:** Skip rounding for settled boxes (4ac4c19)
- **dom:** Relayout only the box that changed (80659fd)
- **dom:** Keep text edits in their box (6787aa8)
- **dom:** Keep text widths between passes (1a1a67e)
- **dom:** Skip snapping zero lengths (caeb9eb)
- **dom:** Snap each box edge once (5e62bc7)
- **dom:** Keep lines between passes (dc8a9e3)
- **dom:** Walk sibling rules once (adce97b)
- **dom:** Lay out abspos boxes once (46fcf13)
- **dom:** Keep snapped boxes on moves (a2b03c9)

### Fixed

- **dom:** Recheck :has() after inserts (5d7e988)
- **render:** Clip every layer on busy pages (ab5f085)
- **deps:** Restore the Linux build (297d047)
- **dom:** Draw checkbox and radio pseudos (12a0200)
- Survive deeply nested pages (ac0bf02)
- **dom:** Rewrap text when floats change (9be68da)
- **dom:** Match :empty like Chrome (4996efd)
- **dom:** Rewrap text on span restyle (7ab9a27)
- **dom:** Percent heights in abspos (435acb1)
- **dom:** Size and re-cut clamped boxes (28aeb0c)
- **dom:** Honor size keywords in limits (a1da09d)
- **dom:** Align rows to textarea text (992863d)
- **dom:** Box stray table children (9e7f6f9)
- **dom:** Honor col percent widths (4e4e6dc)
- **dom:** Fit flex rows to their room (344f9a1)
- **dom:** Grow ratio boxes with content (18fb866)
- **dom:** Fit block buttons to content (920729a)
- **dom:** Keep ratio limits to one axis (8237da5)
- **dom:** Cap columns by cell max-width (c88079c)
- **dom:** Map client rects by transform (61771b3)
- **dom:** Stick inside scroller padding (48808b7)
- **dom:** Keep nowrap boxes on one line (d05317e)
- **dom:** Keep flex row item widths (13aa5ae)
- **dom:** Label submit and reset inputs (9c3303d)

---

## [v0.3.1](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.3.1) - 2026-12-15

### Changed

- Speed up innerHTML and image loading (6f84fe2)

---

## [v0.3.0](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.3.0) - 2026-12-15

### Breaking

- Add popovers, tooltips and file drops (bf2f8d4)

### Added

- **render:** Add pixel format helpers (9a18e47)
- **host:** Add clipboard, drops and winit input (7c1c87c)
- Add folder selection to inputs (2abaffb)
- Accept file drops on inputs (95e1c36)
- Enable date and time input (df561ed)

### Changed

- **deps-dev:** Bump the lint group with 2 updates (83708f7)
- **deps:** Bump the cargo group across 1 directory with 19 updates (f4b8a29)
- **deps:** Bump skrifa from 0.44.0 to 0.48.0 (c1f8711)
- **deps:** Bump wptreport to 0.1.2 and adapt run_info (2026.12.11.0-7203) (4806610)
- **deps:** Bump windows and windows-core to 0.101.0 (2026.12.11.0-7203) (593bd73)

### Fixed

- Replace chrono with jiff (ac23791)
- Preserve live form values (35c1761)
- Enforce maxlength while editing (ebee27b)
- Guard optional file drops (25e56c7)
- Clip SVGs to their viewports (479b007)
- Resize unstyled DOM safely (c40b425)
- Honor form labels and inert controls (9d2673d)
- Honor file picker start folders (3744936)
- Align single-line input text (6feb540)
- Honor input colors and selection (209a8f7)
- Expose picker open state (4dc9ffc)
- Honor readonly text fields (e244467)
- Focus clicked controls (36d6d0d)
- Wire native file inputs (a87bdd6)
- Clamp scroll after layout (a7f7c41)
- Activate controls from keyboard (11772ae)
- Measure scrolled border boxes (286dd18)
- Preserve empty HTML elements (6f117e8)
- Measure inline test targets (a2b7425)
- Dispatch label clicks once (be7319f)
- Skip detached event targets (3c2017e)
- Skip hidden accessibility subtrees (16df179)
- Refresh accessibility after layout (3985448)
- Enable file input in the shell (3b6a291)

---

## [v0.2.1](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.2.1) - 2026-12-09

### Fixed

- **dom:** Keep committed inline layouts across size probes (d2f77d2)

---

## [v0.2.0](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.2.0) - 2026-12-08

### Breaking

- Expand web compat and speed up hot paths (8bf08c6)

### Changed

- **render:** Collapse anyrender into pageframe-render (d7bab06)
- **script:** Port core JS bootstrap to native Rust (bb24f49)
- **render:** Trim VRAM, compact layouts, and cache scenes (77d4f0c)
- **script:** Defer JS bootstrap modules and compact scripts (cbdcc6a)
- **script:** Lazy JS bootstrap and fast listeners/timers (16c0b57)
- **dom:** Compact nodes, bound caches, and speed up paint (f814dda)
- **render:** Cache DirectWrite, Vello pipelines, and shell (75bb403)
- Drop unused self on scrollbar helper (b64b29d)

### Fixed

- Gate device_count to windows tests (74b89a7)

---

## [v0.1.0](https://github.com/RealWhyKnot/Pageframe/releases/tag/v0.1.0) - 2026-12-03

### Changed

- **dom:** Share the Linux font substitute lookup (3af5da2)
- **script:** Use the workspace lints (657b84d)
- Speed up fetch and media playback (3c9f077)
- Upload BGRA video frames directly on GPU (cbcc3f8)
- Optimize canvas and video frame playback (b209172)
- **deps-dev:** Bump the lint group across 1 directory with 3 updates (731ea15)
- **deps:** Bump pin-project-lite (c7464b7)

### Fixed

- Polish rendering and prepare public repo (309fd57)
- Stabilize Windows CI, WPT, and Dependabot (d65d5a5)
- Harden media, GPU present, rAF clock, and canvas (ec2cd2b)
- **script:** Cap HTTP workers and queue the overflow (dff9ea0)
- **script:** Reap idle sockets and name early closes (91881b4)
- **script:** Run fetches beyond the pool when it is busy (6b3acc0)
- **script:** Document unsafe blocks in media decoding (6267347)
- **wpt:** Quarantine busy-wait tests, match paths natively (6ff8889)
- **paint:** Merge straight rows of tall text field frames (ba06478)
- **changelog:** Add blank line after section headings (db24506)
- Use metric-compatible fonts on Linux (eeea6f9)
- **script:** Clear non-Windows clippy errors (2aa79a3)
- **ci:** Stop pwsh globbing the beta tag filter on Linux (0024594)

---
