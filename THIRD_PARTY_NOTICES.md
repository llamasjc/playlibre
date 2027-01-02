# Third-party notices

PlayLibre includes or builds on the following work. Each keeps its own
license, and the full texts are included with the files named.

| Work | Copyright | License | Where |
| --- | --- | --- | --- |
| [Luau](https://github.com/luau-lang/luau) | Roblox Corporation; Lua.org, PUC-Rio | MIT | built in through `vendor/luau0-src` (text below) |
| [mlua](https://github.com/mlua-rs/mlua) | A. Orlenko; rlua | MIT | `vendor/mlua/LICENSE` |
| [rbx-dom](https://github.com/rojo-rbx/rbx-dom) (`rbx_binary`, `rbx_types`, `rbx_xml`, `rbx_dom_weak`, `rbx_reflection`, `rbx_reflection_database`) | Lucien Greathouse and the rbx-dom contributors | MIT | `vendor/rbx_binary/LICENSE`, `vendor/rbx_types/LICENSE` |
| rbx-test-files | The Rojo Developers | MIT | `crates/playlibre-rbx/tests/files/LICENSE-rbx-test-files.txt` (tests only) |
| [rbx_mesh](https://github.com/krakow10/rbx_mesh) | Rhys Lloyd | MIT or Apache-2.0 | `vendor/rbx_mesh/LICENSE-MIT`, `vendor/rbx_mesh/LICENSE-APACHE` |
| [noble-ed25519, noble-hashes, noble-ciphers](https://github.com/paulmillr) | Paul Miller | MIT | `web/vendor/crypto.js` |
| [qrcode-generator](https://github.com/kazuhikoarase/qrcode-generator) | Kazuhiko Arase | MIT | `web/vendor/qr.js` |
| [Selawik](https://github.com/microsoft/Selawik) | Microsoft Corporation | OFL 1.1 | `crates/playlibre/assets/fonts/Selawik-OFL.txt` |
| [Atkinson Hyperlegible](https://www.brailleinstitute.org/freefont/) | Braille Institute of America | OFL 1.1 | `crates/playlibre/assets/fonts/AtkinsonHyperlegible-OFL.txt` |
| [Noto Sans SC](https://github.com/notofonts/noto-cjk) | Adobe | OFL 1.1 | `crates/playlibre/assets/fonts/NotoSansSC-OFL.txt` |
| [Noto Sans JP](https://github.com/notofonts/noto-cjk) | Adobe | OFL 1.1 | `crates/playlibre/assets/fonts/NotoSansJP-OFL.txt` |
| [Noto Sans KR](https://github.com/notofonts/noto-cjk) | Adobe | OFL 1.1 | `crates/playlibre/assets/fonts/NotoSansKR-OFL.txt` |
| [IBM Plex Mono](https://github.com/IBM/plex) | IBM Corp. | OFL 1.1 | `crates/playlibre/assets/fonts/IBMPlexMono-OFL.txt` |
| [DejaVu Sans](https://dejavu-fonts.github.io) | Bitstream, Inc.; DejaVu authors | Bitstream Vera / public domain | `crates/playlibre/assets/fonts/DejaVuSans-LICENSE.txt` |
| [Phosphor](https://phosphoricons.com) | Romet Tagobert | MIT | `web/fonts/Phosphor-LICENSE.txt` |
| [Twemoji](https://github.com/jdecked/twemoji) | Twitter, Inc.; Jason Sofonia & Justine De Caires | CC-BY 4.0 | `crates/playlibre/assets/emoji/Twemoji-LICENSE.txt` |

Every other Rust crate PlayLibre uses is listed in `Cargo.lock`, under
MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0, Unicode-3.0 or a similar
permissive license; each crate's license ships with its source.

## Luau

```
MIT License

Copyright (c) 2019-2026 Roblox Corporation
Copyright (c) 1994–2019 Lua.org, PUC-Rio.

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
