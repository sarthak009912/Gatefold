<div align="center">
  <img src="assets/gatefold.png" width="96" height="96" alt="">
  <h1>Gatefold</h1>
  <p>A desktop music player for Windows 11.</p>
  <p><strong><a href="https://github.com/sarthak009912/Gatefold/releases/latest">Download for Windows x64</a></strong> &nbsp; · &nbsp; <a href="#build-from-source">Build from source</a> &nbsp; · &nbsp; <a href="https://github.com/sarthak009912/Gatefold/issues">Report an issue</a></p>
</div>

Gatefold keeps the music playing while you browse. Start a song, open an album, or look through an artist’s releases. The player stays in view, with the waveform, queue, and volume controls always within reach.

## Get started

Download the Windows x64 ZIP from [Releases](https://github.com/sarthak009912/Gatefold/releases/latest), extract it, and open `Gatefold.exe`. The app is portable. You’ll need an internet connection to browse the catalog and stream music.

Press **Ctrl+K** to find a song, artist, or album. Use the arrow keys to move through results and **Enter** to open a selection. Press **Esc** to return to the page you were browsing.

## Listening in Gatefold

- **Home** pairs featured tracks with new releases and recent plays. The colors follow the artwork as you browse.
- **Library** keeps your liked songs and playlists on this computer. Use the **+** beside a playing track to add it to a playlist.
- **Now playing** opens when you click the cover in the player. Drag the waveform to seek, or click a line of synced lyrics to jump to that part of the song.
- **Up next** shows what’s coming. Turn on autoplay radio to keep listening when the queue runs out.

Open **Settings** at the bottom of the sidebar to change audio quality, autoplay, or motion preferences.

## Your data

Gatefold stores playlists, liked songs, settings, and cached data in `%LOCALAPPDATA%\Gatefold`. Back up this folder before moving to another PC. The greeting uses your Windows username locally.

Search queries and playback requests go to YouTube Music and YouTube. Gatefold also sends track details to LRCLIB to look up lyrics. Catalog access, streaming, and synced lyrics depend on provider availability and your region.

## Build from source

Gatefold is written in Rust using GPUI. On Windows 11, install stable Rust for x64 MSVC, Visual Studio Build Tools with **Desktop development with C++**, and the Windows SDK with `fxc.exe`.

From the repository root, run the following in PowerShell.

```powershell
cargo run --locked --target x86_64-pc-windows-msvc
```

You can also double-click `Run-Gatefold.cmd`. For an optimized build, run `cargo build --release --locked --target x86_64-pc-windows-msvc`.

## Contributing

[Open an issue](https://github.com/sarthak009912/Gatefold/issues) to report a bug or propose a change. For bugs, include the Gatefold version, your Windows version, and steps to reproduce the problem. Remove usernames and other personal details from screenshots and logs.

Before submitting a pull request, run `cargo fmt --all -- --check` and `cargo test --locked --target x86_64-pc-windows-msvc`.

## License

Gatefold is available under the [MIT License](LICENSE).
