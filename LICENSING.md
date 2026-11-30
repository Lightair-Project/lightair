# Licensing

Copyright © 2026 Bregas S. Wicaksono (MoonGoblin).

Lightair, the desktop app, is **dual-licensed**. You may use it under either:

1. **The GNU General Public License, version 3 or (at your option) any later version**
   (`GPL-3.0-or-later`, the text is in `LICENSE`). This is the licence everyone gets: use it,
   study it, change it and share it, on the GPL's terms, which include publishing the source of
   anything you distribute that's built on it.
2. **A commercial licence from the copyright holder**, for use the GPL doesn't allow, such as in
   a product whose own source isn't published. Ask the copyright holder through GitHub
   (https://github.com/MoonGoblinDev).

## Who holds the copyright

Bregas S. Wicaksono, who publishes as MoonGoblin, wrote Lightair and holds its copyright: every
commit in this repository is the owner's. The parts written by others are listed below; each is
under a permissive licence that allows both sets of terms, and keeps its own notice.

## Trademarks: the name and the logo

"Lightair" and the Lightair logo and app icon are trademarks of Bregas S. Wicaksono (MoonGoblin).
Neither licence above grants any right to use them (the GPL's section 7(e) allows declining
trademark rights, and this is that). The brand's files, `branding/` and the copies of the icon
and logo inside the app, its installers and the virtual camera's picture, are **not** licensed
under the GPL or the commercial licence: all rights reserved.

So you may build, change and share Lightair under the GPL, but a version you distribute that
isn't the owner's must carry its own name and icon, not Lightair's. Saying factually that your
work is based on Lightair is fine.

## Lightair Core

Lightair is built on Lightair Core (https://github.com/Lightair-Project/lightair-core), which has
the same owner and the same two licences (its `LICENSING.md`).

## Contributions

Because the copyright holder licenses Lightair on two sets of terms, contributions can only be
accepted from people who agree that their work may be licensed both ways. See `CONTRIBUTING.md`.

## Third-party parts

| What | Where | Licence |
|---|---|---|
| GPUI and gpui-kit's components, vendored and changed | `third_party/gpui-base`, `third_party/gpui-component`, `third_party/gpui-pre-windows` | Apache-2.0 (`LICENSE-APACHE` in each) |
| The `.moc3` avatar runtime | `crates/lightair-moc3` | MIT (`LICENSE`, `NOTICE.md`) |
| The Inochi2D and nijilive puppet runtime | `crates/lightair-inochi2d` | BSD-2-Clause (`LICENSE`, `NOTICE.md`) |
| The trackers' models and the canonical face model | `modules/lightair-effect-stack/data/models` | Apache-2.0 and MIT (`NOTICE.md`) |
| The streaming platforms' logos (YouTube, Twitch, …), shown to identify destinations | `crates/lightair-app/assets/icons/platforms` | The SVG drawings are Simple Icons' (CC0 1.0); the logos stay their owners' trademarks, used under each brand's guidelines (`SOURCE.md`) |

Dependencies are listed by `cargo metadata` and keep their own licences; none is GPL-, LGPL- or
AGPL-only. The programs shipped beside the app (FFmpeg, whisper.cpp and their libraries) and
Chromium keep their own licences; the app lists them all in Settings › About › Licences.
