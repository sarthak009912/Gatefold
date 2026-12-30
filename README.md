# Gatefold

A desktop music player built in Rust with GPUI Kit and GPUI Fast. Home uses online chart metadata and artwork. Your liked songs, personal playlists and settings live on this device. On Windows, Gatefold uses `%LOCALAPPDATA%\Gatefold`.

## Run on Windows 11

Use current stable Rust for x86-64 MSVC, Visual Studio Build Tools with **Desktop development with C++**, and a Windows SDK that includes the Direct3D shader compiler `fxc.exe`. Clone or extract the repository to a short local path. Open the Gatefold folder and double-click `Run-Gatefold.cmd`. The launcher uses Cargo and keeps the window open if the build fails. The first build needs an internet connection.

Alternatively, run the following in PowerShell from the folder containing Cargo.toml.

```powershell
cargo run --locked --target x86_64-pc-windows-msvc
```

The first run downloads and compiles dependencies. GPUI Fast finds the shader compiler from the Windows SDK. If detection fails, set `GPUI_FXC_PATH` to the full path of the SDK's `fxc.exe` before running Cargo. Cargo may report unmatched dev profile entries for `gpui`, `gpui-pre` and `rustybuzz`. Those requested entries are retained for compatibility. The active Fast packages have their own optimized entries.

For a release build, run `cargo build --release --locked --target x86_64-pc-windows-msvc`. The executable is `target\x86_64-pc-windows-msvc\release\gatefold.exe`.

## Using Gatefold

- Home cycles through featured tracks every eight seconds. Select a dot or arrow to switch tracks manually. Turning on Reduce motion stops automatic rotation.
- Type in the search field below the title bar or press Ctrl+K. Switch between Songs, Artists and Albums. Use Up, Down and Enter to select a result. Clear the field or press Escape to return. Playing a result keeps the list open.
- Open Settings at the bottom of the sidebar. Click the Gatefold logo to collapse or expand the sidebar.
- Create a personal playlist in the sidebar. Open it and select Add songs, or use the plus beside a playing track. The public catalog and your playlists are separate.
- Click the dock artwork to expand the player. Drag the waveform to seek. Select a timed lyric line to jump to it. Hide lyrics centers the player. Some tracks have plain lyrics or no lyrics.
- The online catalog, artwork, streams and timed lyrics depend on provider availability. Metadata searches use the existing YouTube Music integration. The player also checks LRCLIB when timed lines are missing. Search queries and track details are sent to the relevant providers.

## Verification

```powershell
cargo fmt --all -- --check
cargo build --locked --target x86_64-pc-windows-msvc
cargo test --locked --target x86_64-pc-windows-msvc
```

Add `-- --include-ignored --nocapture` to the test command to include live chart and search metadata checks. They require network access and can vary with region and availability.
