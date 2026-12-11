# thinking-orbs (vendored)

The dotted "thinking orb" animations Kratos shows while an agent works.

- Source: https://github.com/FrancoEscob/gpui-thinking-orbs at commit `8bb9203`, MIT (see `LICENSE`).
- That crate ports [thinking-orbs](https://github.com/Jakubantalik/thinking-orbs) by Jakub Antalik, also MIT.

## What is here

`src/engine/`, `src/presets.rs` and `src/types.rs` are copied unchanged. They compute where each dot of an orb sits at a
given moment and have no dependencies.

`src/lib.rs` is Kratos's own: it exposes the geometry without the upstream widget and painter.

## Why it is copied

The upstream crate depends on GPUI 0.2.2 from crates.io. Kratos builds against a fork of GPUI, and two GPUIs cannot
share a window, so Kratos takes the geometry only and paints the dots itself (`crates/kratos-app/src/orb.rs`), in the
color of the model's maker and at the display's frame rate.

The workspace excludes this folder, so Kratos's lints and complexity limit do not apply to it, as for any dependency.
To update it, copy the same three parts from a newer upstream commit and change the commit above.
