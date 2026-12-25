# search-ui

The interface of [Search](https://searchbrowser.app) (Office Commun, MIT), ported from SwiftUI to Rust for AerOS.
`no_std`, no dependencies, no `unsafe`, whole numbers only.

It draws, animates and answers the pointer and the keys. It has no browser in it: whatever a button is for comes out
as an `Action`, and what is shown comes in as a `Model`.

| | |
|---|---|
| `parts/` | what is on the screen: side bar, tab bar, address field, settings, lists, menus, questions, welcome … |
| `window.rs` | puts the parts together to one window |
| `model.rs` | what the browser tells the interface: tabs, spaces, bookmarks, downloads … |
| `state.rs` | what the interface keeps itself: open panels, typed words, settings |
| `action.rs` | what the interface asks of the browser |
| `motion.rs` | springs and fades between one layout and the next |
| `view.rs`, `layout.rs`, `ui.rs` | the small toolkit the parts are written in |
| `canvas.rs` | the two traits a system has to implement |
| `icon.rs` | the symbols, redrawn as lines (Apple's own can't be copied) |
| `data.rs` | settings and commands, made from the original by `tools/gen_data.py` |

## Into AerOS

1. In `kernel/Cargo.toml`, under `[dependencies]`: `search-ui = { path = "../search-ui" }` (wherever the folder is).
2. Copy `aeros/search_host.rs` to `kernel/src/` and add `mod search_host;` to `main.rs`.
3. In the window that is to hold it:

```rust
let mut search = Search::new(model)?;           // None without the system's fonts
search.resize(width, height, 1024);             // 1024 is a scale of 100 %
let (action, redraw) = search.event(event);     // an aerui::Event, counted from the window's corner
search.send(UiEvent::Key(UiKey::Char(letter))); // typed letters, scrolling, double clicks
if search.tick(ms) { /* paint the next frame too */ }
search.paint(painter, origin, frost, &|_| None);
```

`search.page()` is where the web page goes at this moment; it glides along when the side bar folds. After changing
`search.model`, call `search.lay_out()`. To make a button work, match on the `Action` that `event` gives back.

Glass goes through `Painter::frosted_rounded_rect` with the `FrostStyle` handed to `paint`. The kernel's letters have
one weight and no transparency, so the adapter draws heavy ones twice and mixes faint ones with what is behind them.
`Ui::set_pace` turns the motion down or off.

## Looking at it

```
cargo test
cargo run --example preview                # every picture, to preview/
cargo run --example preview -- settings    # only those, and one sheet of them all
```

The previews use the fonts of Windows. `demo/` is the same interface alive in a web page: build it with
`cargo build --release --target wasm32-unknown-unknown`, copy the `.wasm` to `demo/web/` and serve that folder.
That file has Windows's fonts in it, so don't pass it on.

## Not the same as the original

- The developer tools are a package of their own in Search and are not ported.
- Some special motions are plainer: "Close All" of the peeks fades rather than vanishing in a wave, symbols don't
  bounce, and nothing blurs on its way.
- The "Dusk" gradient has two colours in place of three.
- Words about iCloud, iPhone, the keychain and the Mac are still the original's.
